# ODIX — Open Dictionary Index & Text — Spec v0.1

Draft, December 2026 · 中文版：[spec.zh-CN.md](spec.zh-CN.md)

## Goals and non-goals

ODIX (Open Dictionary Index & Text) is an open, high-performance dictionary format designed for fast indexing and structured text storage. Files are read-only. It opens in constant time, answers a headword lookup with at most one small decompression, and has prefix, fuzzy and full-text search built in.

Goals, in priority order:

1. **Performance first.** Opening a file does no decompression and no work that grows with dictionary size. Every index is searched in place from a memory-mapped file.
2. **Search built in.** Exact, prefix and fuzzy headword lookup, plus full-text search over entry bodies, without the reader building its own index.
3. **No larger than MDX.** Achieved with zstd and a trained dictionary, not with large blocks that slow lookups.
4. **One unambiguous spec.** Key normalization and tokenization are declared in the file, so every reader finds the same entries.

Non-goals:

- **Compatibility with MDict readers.** A converter handles migration from MDX.
- **Embedded media.** Images, audio and fonts live in a companion ZIP file, which replaces MDD.
- **In-place editing.** Files are built once and rebuilt to change.
- **Content protection in v0.1.** A flag and section type are reserved; the scheme is an open question.

## Design overview

ODIX keeps MDX's basic idea, compressed entries plus an index, but every index is searched in place and every compressed block is small.

```mermaid
flowchart TD
    Q["Headword query<br/>(exact, prefix or fuzzy)"] --> S1["1 · Normalize the query<br/>(profile in META)"]
    S1 --> S2["2 · Walk the KEYS FST<br/>in the mapped file"]
    S2 --> S3["3 · Read the entry ids<br/>(a MULT list when there are several)"]
    F["Full-text query"] --> T["Terms in FTSI → postings in FTSP"]
    T --> S3
    S3 --> S4["4 · Binary-search BIDX<br/>for the entry's block"]
    S4 --> S5["5 · Decompress the ~16 KB block with ZDIC<br/>(or take it from the block cache)"]
    S5 --> S6["6 · Slice the entry, convert it to HTML<br/>and wrap it in the TMPL templates"]
```

Prefix and fuzzy queries walk the same FST as an exact lookup. A full-text query turns its postings into entry ids and joins the path at the block index.

### What changes from MDX 2.0

| Area | MDX 2.0 | ODIX |
| --- | --- | --- |
| Headword index | Compressed key blocks, decompressed before searching | FST searched in place from the mapped file |
| Sort rules | Implied by header flags; each reader reimplements them | Normalization profile declared in `META` |
| Finding a record | Global offset, mapped to a block by adding up block sizes | Entry id, then binary search of a fixed-width block index |
| Compression | zlib or LZO, blocks of about 64 KB | zstd with a trained dictionary, blocks of about 16 KB |
| Redirects | `@@@LINK=` entries, followed at read time | Extra keys pointing at the target, resolved at build time |
| Prefix and fuzzy search | Not in the format | FST range and Levenshtein automaton |
| Full-text search | Not in the format | Inverted index sections |
| Resources | MDD, a second file in MDX's own format | Standard ZIP files, media stored uncompressed |
| Integrity | Adler-32 per block | CRC32C on the header, XXH3-64 per section, zstd frame checksums |

## File layout and header

An ODIX file is a 64-byte header, a section table, and sections that each start on a 4096-byte boundary. A reader opens it by reading the first page and memory-mapping the rest.

Rules for the whole file:

- All integers are little-endian. Strings are UTF-8.
- Sections start on 4096-byte boundaries, so each maps onto whole pages. Padding is zero bytes.
- The builder writes sections first and the header last, then renames the file into place, so a partial file never looks valid.
- Entry ids are `u32`, limiting a file to about 4.29 billion entries. Offsets are `u64`.

### Header (64 bytes)

| Offset | Size | Field | Notes |
| --- | --- | --- | --- |
| 0 | 9 | Magic | `4F 44 49 58 00 0D 0A 1A 0A` (`ODIX\0\r\n\x1a\n`), which catches text-mode transfer damage |
| 9 | 7 | Reserved | Zero |
| 16 | 2 | Major version | `1`. A reader refuses a major version it doesn't know. |
| 18 | 2 | Minor version | `0`. Minor versions only add optional sections. |
| 20 | 4 | Flags | Bit 0: full-text index present. Bit 1: content encrypted (reserved). Bit 2: resource ZIP expected. |
| 24 | 4 | Entry count | Number of entries |
| 28 | 4 | Key count | Number of keys in the headword index, variants included |
| 32 | 8 | Section table offset | Usually 64 |
| 40 | 4 | Section count |  |
| 44 | 4 | Header CRC32C | Over bytes 0–63 with this field zeroed, plus the section table |
| 48 | 16 | File UUID | Pairs the file with its resource ZIPs |

### Section table (32 bytes per section)

| Offset | Size | Field | Notes |
| --- | --- | --- | --- |
| 0 | 4 | Type | Four ASCII characters, such as `KEYS` |
| 4 | 4 | Flags | Bit 0: critical. A reader that doesn't know a critical section must refuse the file. |
| 8 | 8 | Offset | From the start of the file, a multiple of 4096 |
| 16 | 8 | Length | In bytes, excluding padding |
| 24 | 8 | Checksum | XXH3-64 of the section bytes |

### Section types in v1

| Type | Required | Contents |
| --- | --- | --- |
| `META` | Yes | UTF-8 JSON: title, languages, author, licence, content type, compact HTML style table, normalization and tokenizer profiles, resource ZIP names, page count, the author's own properties (`custom`) |
| `KEYS` | Yes | Finite state transducer (FST) mapping normalized headwords to entry ids |
| `MULT` | When needed | Entry-id lists for keys that match more than one entry |
| `ANCH` | No | The places in entries that redirects lead to. See [Anchors](#anchors-anch). |
| `HWRD` | Yes | Display headwords, front-coded, in entry-id order |
| `BIDX` | Yes | Block index: where each content block is and which entries it holds |
| `ZDIC` | No | Trained zstd dictionary used by the content blocks |
| `BLKS` | Yes | Content blocks, each an independent zstd frame |
| `TMPL` | No | Page and entry templates: page head (CSS, scripts), page body header and footer, entry header and footer. One zstd frame. |
| `FTSI` | No | FST mapping full-text terms to postings offsets |
| `FTSP` | No | Postings lists |
| `FTSN` | No | One-byte quantized length per entry, for ranking |
| `RANK` | No | `u16` popularity per entry, for ordering completions |
| `TOCS` | No | Table-of-contents trees, with slug and entry-link indexes |
| `VIEW` | For JSON | The views that make HTML of entries in JSON. One zstd frame, marked critical. Not allowed with other content types. See [JSON](#json). |
| `USER` | No | The dictionary author's own data: named items the format gives no meaning. See [Author's data](#authors-data-user). |

## Headword index

Headwords live in a finite state transducer (FST): a compressed automaton that shares both prefixes and suffixes and is searched directly from the mapped file. One structure answers exact, prefix and fuzzy lookups, with no decompression and no in-memory index.

### Normalization

Every key is normalized before it is stored or looked up. The profile is declared in `META`, so readers don't have to guess the sort rules the way they do with MDX.

```json
"normalization": {
  "name": "odix-norm-1",
  "nfkc": true,
  "casefold": "full",
  "strip_marks": false,
  "strip_chars": ["-", "_", "'", "’"],
  "collapse_whitespace": true,
  "unicode_version": "18.0.0"
}
```

- Steps run in a fixed order: NFKC, case folding (none when the dictionary is case-sensitive), removal of combining marks if enabled, removal of the listed characters, whitespace trimmed and runs of spaces made one.
- `strip_chars` lists exactly the characters the person converting chose to ignore, one character per string; nothing else is removed. Spaces, periods and accents stay unless listed: `o.k.` and `ok`, `café` and `cafe` are different keys. An empty list ignores nothing. Readers also accept the older form, a single string.
- `strip_marks` is false in files the converters write; readers still honour `true` in older files.
- If removing the listed characters would leave a key empty (a headword `-` with `-` listed), the key is the text normalized with nothing removed. Headwords, redirect keys and queries all take this fallback, so they still meet.
- MDict's `StripKey` is not used: an MDX converts with no characters ignored unless some are chosen. Its `KeyCaseSensitive` sets `casefold` (`none` when Yes) unless the converter is told otherwise.
- One KEYS index. Each entry keeps its display headword as written (HWRD) and each redirect its own spelling (VARS). Several entries can share a key; a lookup returns all of them: first those whose headword is spelled as typed, then those reached by a redirect spelled as typed, then those matching either ignoring case, then the rest, each group in entry order.
- Redirects resolve with the same rules lookups use. A target still not found is a dangling redirect; a converter may report a diagnostic-only match found with MDict's punctuation ignored, without changing the redirect or the keys.
- The Unicode version is recorded because case-folding tables change between versions.
- Keys are sorted by the bytes of their normalized UTF-8 form. Entry ids follow the same order, so entry 0 is alphabetically first.
- Entries with the same key are ordered by the UTF-8 bytes of their display headword, and those with the same headword, byte for byte, keep the order of the source: the order of an MDX's key list, or of the entries in source text, one file after another. Builders must not reorder them, because that order is the author's and lookups show it.

### Case folding

Lookups are case-insensitive by default, and entries that differ only in case are all found and listed with the exact-case match first.

`casefold` takes one of three values:

| Value | Folding | Use for |
| --- | --- | --- |
| `"full"` | Unicode full case folding (CaseFolding.txt statuses C and F). ß folds to "ss", so "Straße" matches "STRASSE". | Default for most languages |
| `"turkic"` | Full folding with the Turkic mappings (status T) in place of the default ones: I folds to ı, and İ folds to i | Dictionaries whose headwords are Turkish or Azerbaijani |
| `"none"` | No folding; lookups are case-sensitive | Only when case-insensitive lookup is unwanted |

Choose the value by the language of the headwords, not the definitions. An English–Turkish dictionary uses `"full"`; a Turkish–English one uses `"turkic"`.

**Entries that differ only in case.** Words like "Polish" and "polish", or "US" and "us", fold to the same key, so the key points to a `MULT` list. Builders keep every entry; they never merge or drop entries that differ only in case. Readers order the list:

1. Entries whose display headword is spelled exactly as typed, case and accents included.
2. Entries reached by a redirect spelled exactly as typed.
3. Entries matching either of those when case is ignored.
4. The rest.

Each group keeps entry-id order. An MDX dictionary with `KeyCaseSensitive="Yes"` converts with `"none"` unless the converter is told otherwise; converted with `"full"`, its case-distinct entries end up in one `MULT` list, and this ordering puts the exact-case entry first.

### Values

Each FST key maps to a `u64`. The top two bits say how to read it.

| Bits 63–62 | Meaning | Low 32 bits |
| --- | --- | --- |
| `00` | One entry, exact headword | Entry id |
| `01` | One entry, reached through a variant or redirect | Entry id |
| `10` | Several entries (homographs, or keys that normalize alike) | Index into `MULT` |

`MULT` holds, for each list, a varint count followed by varint entry ids. Each id is shifted left one bit, and the low bit marks a variant.

### Redirects and variants

MDX stores redirects as entries whose body is `@@@LINK=target`, so a lookup can take two round trips. ODIX resolves these at build time: the redirect becomes an extra key pointing straight at the target entry, with the variant bit set. Inflected forms ("ran" pointing to "run") use the same mechanism, and the reader can show "ran → run".

### Anchors (`ANCH`)

A redirect can lead to a place in an entry: `@@@LINK=test#part2` leads to the entry "test", and there to the element with the id `part2`. The anchor belongs to the redirect. The key still points at the entry like any other variant, and `ANCH` holds the anchor for it. A file whose redirects have no anchors has no such section.

- Layout: a `u32` length, an FST of that length, then the anchors.
- FST keys: the normalized key, a zero byte, the redirect's own spelling, a zero byte, and the entry id as a big-endian `u32`.
- FST values: the offset of the anchor, counted from the end of the FST. An anchor is a varint length and that many bytes of UTF-8, without the `#`, as the source wrote it. Redirects with the same anchor share it.

A reader asks for the anchor with the word that was looked up and the entry that was chosen. The first of these that applies decides:

1. The entry's display headword is spelled as typed: none, the entry opens at its start.
2. A redirect to the entry is spelled as typed: its anchor, if it has one.
3. The entry's own headword has the key that was looked up: none.
4. A redirect to the entry matches when case is ignored, or else any with this key: its anchor.

When several entries are shown, the page scrolls to the first that has an anchor. An application looks for the element with that id, first as it is written and then with `%XX` decoded, as browsers do. When there is none, the entry opens at its start.

The section is not critical. A reader that doesn't know it finds the same entries and opens them at their start.

### Display headwords (`HWRD`)

The FST stores normalized keys, so the original spelling, case and accents are kept separately. Headwords are stored in entry-id order in blocks of 32, front-coded: the first headword in full, then each following one as a shared-prefix length and a suffix.

- Layout: `u32` block count, a `u32` offset per block, then the blocks.
- Finding entry *e*: block *e* / 32, then decode at most 31 neighbours.
- Neighbouring entries share long prefixes because entries are in sorted order, so front coding saves a lot.

### Lookups

- **Exact:** normalize the query, walk the FST, read the entry id(s), then order them as described under Case folding.
- **Prefix:** stream the FST range from the prefix to the prefix followed by `0xFF`. Results come in sorted order. If `RANK` is present, a reader can take the top *n* by rank instead.
- **Fuzzy:** build a Levenshtein automaton for the query and intersect it with the FST, so only matching paths are visited. Recommended reader policy: no fuzzing under 3 characters, edit distance 1 for 3–5 characters, distance 2 from 6. Transpositions count as one edit.

Fuzzy policy is reader behaviour, not part of the file format. The format only guarantees that the FST supports automaton intersection.

## Content storage

Entry bodies are packed in entry-id order into small blocks, about 16 KB each, and every block is compressed as its own zstd frame using a shared trained dictionary. Small blocks keep lookups fast; the dictionary keeps them small.

### Why zstd with a trained dictionary

- Zstd decompresses several times faster than zlib at similar ratios.
- Dictionary entries are short and repetitive: the same tags, labels and phrases everywhere. A dictionary trained on a sample of entries gives each small block that shared vocabulary up front, recovering most of the compression a large block would get.
- MDX has to choose between big blocks (small file, slow lookup) and small blocks (fast lookup, big file). The trained dictionary removes most of that trade-off.

### Block index (`BIDX`)

One 24-byte record per block, sorted by first entry id:

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 8 | Offset of the block within `BLKS` |
| 8 | 4 | Compressed size |
| 12 | 4 | Uncompressed size |
| 16 | 4 | First entry id |
| 20 | 2 | Entry count |
| 22 | 2 | Flags. Bits 0–3 codec: `0` stored, `1` zstd. Bit 4: uses `ZDIC`. |

To find entry *e*, binary-search `BIDX` for the last block whose first entry id is ≤ *e*. With 16 KB blocks, a million entries need tens of thousands of records, under 1 MB, which stays in cache after a few lookups.

### Block payload

After decompression a block is:

1. `u32` *n*, the number of entries.
2. *n* + 1 `u32` offsets, relative to the start of the data.
3. The entry bodies, back to back.

Entry *i* of the block is the bytes from offset *i* to offset *i* + 1. No scanning or delimiter search is needed.

### Entry bodies

- The format is declared in `META` (`"content": "html"` for example). Five types are allowed; see Content types.
- Shared CSS, scripts and wrapper markup go in `TMPL` once, never repeated per entry; see Templates. Compact HTML's style markers are a separate mechanism, described under Content types.
- Links to other entries use `entry://<headword>`. Links to resources use `res://<path>`.
- Entries in JSON are stored in their [normal form](#normal-form).
- Builders should minify HTML. Whitespace is wasted bytes even after compression.

### Builder settings

| Setting | Default | Range | Effect |
| --- | --- | --- | --- |
| Target block size | 16 KB | 4–64 KB | Smaller: faster lookup. Larger: smaller file. |
| Dictionary size | 112 KB | 0–256 KB | 0 disables `ZDIC` |
| Training sample | 10% of the entry text, at most 300 times the dictionary size (about 33 MB) | | Every *n*th entry across the whole dictionary, so the sample covers all of it |
| zstd level | 19 | 1–22 | Build time only; decompression speed is unaffected |

An entry larger than the target size gets a block to itself.

### Reader guidance

- Load the dictionary once into a reusable decompression dictionary object (`ZSTD_createDDict`) and reuse one decompression context. Re-loading the dictionary per block is the most common way to lose zstd's speed.
- Keep a cache of recently decompressed blocks, keeping the most recently used. 32 blocks (about 512 KB) covers browsing neighbouring headwords.
- Decompress into a reused buffer sized from `BIDX`, not a fresh allocation each time.

## Content types

Each file declares one content type in `META`, and every entry body uses it. The Rust core converts every type to HTML for display, so the Android and Windows apps render entries identically in their web views.

| Type | `META` value | Body | MDX equivalent |
| --- | --- | --- | --- |
| HTML | `"html"` | HTML fragment | `Format="Html"` |
| Compact HTML | `"html-compact"` | HTML with numbered style markers, expanded at read time | `Format="Html"` with `Compact="Yes"` (some files spell it `Compat`) |
| Markdown | `"markdown"` | CommonMark with a few extensions | None |
| Plain text | `"text"` | UTF-8 text | `Format="Text"` |
| JSON | `"json"` | One JSON object, made into HTML by the dictionary's views | None |

A file can't mix types. A Markdown dictionary that needs HTML for a few entries can use inline HTML, which CommonMark allows.

### Compact HTML

Compact HTML keeps MDict's style substitution: a marker such as `` `3` `` in the body stands for a pair of opening and closing strings from a style table.

- The style table lives in `META` as `"compact_styles"`, keyed `1` to `255`, for example `{"3": ["<span class=\"pos\">", "</span>"]}`.
- **Expansion rule**, matching MDict: split the body at each marker. Text before the first marker is unchanged. Each later piece becomes the marker's opening string, then the piece, then its closing string. If a piece ends with a line break, the break goes after the closing string.
- A literal backtick-number-backtick in content must be written with `&#96;` for the backticks, or it will be read as a marker.
- Expansion is one linear pass in the Rust core, done right after decompression.

The trained zstd dictionary already compresses repeated tags well, so compact HTML may save little in ODIX. The converter keeps compact MDX files compact by default, and the benchmark compares both forms on real dictionaries.

### Markdown

- **Syntax:** CommonMark 0.31, plus GitHub-style tables, strikethrough and autolinks.
- **Links and media:** standard Markdown links with ODIX schemes, for example `[run](entry://run)` and `![](res://img/run.webp)`.
- **Anchors:** headings may carry an id, written `## Usage {#usage}`, so table-of-contents nodes and links can point inside an entry.
- **Styling:** Markdown has no class attributes, so CSS in the page head template styles elements by type, such as `h2` or `em`, or through classes on the entry header's wrapper. For anything finer, use an inline HTML `span` with a class.
- **Rendering:** the Rust core renders Markdown to HTML with pulldown-cmark. For a dictionary-sized entry this should be small next to decompressing the block; the benchmark measures it.
- **Safety:** inline HTML in Markdown passes through the same sanitizing as HTML entries.

### Plain text

Rendered with HTML special characters escaped and line breaks kept. No other formatting.

### JSON

An entry is one JSON object with the fields its author chose; ODIX has no schema. The dictionary's **views**, templates in the `VIEW` section, make HTML of it when it is shown. The HTML is then treated like that of any other entry: `TMPL` goes around it, and its links are mapped. Links are not rewritten when the file is built, so views and markup use `entry://` and `res://`.

`META` has an object `json`, which JSON needs:

```json
"json": {
  "rules": "odix-json-1",
  "views": "odix-view-1",
  "no_search": ["/**/id", "/pronunciation/audio"],
  "markup": ["/**/definition"],
  "words": ["/synonyms/*", "/**/entry"]
}
```

`rules` names the rules for the normal form, `views` those for the views. A reader refuses a file with a name that it doesn't know.

#### Normal form

By `odix-json-1`, an entry is an object as RFC 8259 defines it. Also refused are the same field twice in one object (compared after reading escapes), half a surrogate pair, `\u0000`, a byte order mark, and more than 128 levels of objects and lists.

The normal form is the entry **without the spaces, tabs, line feeds and carriage returns outside strings. Nothing else changes:** not the order of fields, not how a number is written, not the escapes. It isn't JSON Canonicalization (RFC 8785).

The file holds the normal form. The entry's `base_hash`, which says whether an entry is still the same, is XXH3-64 with seed 0 over its bytes, as 16 lowercase hex digits. (For the other content types it is taken over the entry's HTML.) So it doesn't change with the views.

| Entry | `base_hash` |
| --- | --- |
| `{}` | `1349cde127705c16` |
| `{"a":1}`, also written `{ "a" : 1 }` | `c5e3762ffc8453c6` |
| `{"a":1.1}` | `44fb9b37cf9ae1ca` |
| `{"a":1.10}` | `79a1b1777276755f` |
| `{"a":"é"}` | `6eb1cbd073e2514e` |
| `{"a":"\u00e9"}` | `e3eee6e53f35ffa3` |

#### Fields a program needs to know

The three lists are optional. They say what strings are, for search, checks and renaming, and never change what a view puts out. Their items are JSON Pointers (RFC 6901) in which `*` is any one field or item and `**` any number of levels, also none. In a name, `~2` stands for `*`.

| List | Counts for | Meaning |
| --- | --- | --- |
| `no_search` | The value and everything in it | Left out of search |
| `markup` | The value and everything in it | Its strings are HTML |
| `words` | Only a string named by the pointer itself | The string is the headword of an entry, perhaps with `#anchor` |

A string in both `markup` and `words` is an error. A string in none of the lists is text.

#### `VIEW`

One zstd frame with its content size, at most 16 MB of parts, laid out like [`TMPL`](#section-layout). A part's name is its file name. `entry.html` must exist; `schema.json`, a JSON Schema for editors, may. Readers ignore parts whose names don't end in `.html`.

#### Views

By `odix-view-1`, a view is a template in a small part of the Jinja language. It sees `entry` and `headword`, and nothing else.

| | |
| --- | --- |
| Tags | `if`, `elif`, `else`, `for` with `loop`, `set` with a value, `with`, `include` with a name in quotes |
| Filters | `markup`, `tojson`, `entry_link`, `res`, `items`, `join`, `length`, `first`, `last`, `default` |
| Tests | `is defined`, `is string`, `is sequence`, `is mapping`, with or without `not` |
| Comparisons | `==`, `!=`, `<`, `<=`, `>`, `>=`, `in`, `not in`, two values at a time |
| Logic | `and`, `or`, `not`, `a if b else c` |

Everything else is an error in the view: calculating, calling functions, macros, `extends`, `raw`, `safe`.

- **What `{{ … }}` puts out is escaped for HTML** (`&`, `<`, `>`, `"`, `'`), wherever it stands. A missing field, `null`, a list or an object can't be put out; a missing field can be tested, looped over and given a default.
- **`markup`** puts a string out as it is, byte for byte, with any tags, attributes, comments and scripts, also tags of the author's own. The string must stand by itself: each tag closed in order, nothing left open, no `html`, `head`, `body`, `frameset` or `plaintext`. `/>` closes only HTML's own empty elements and those in SVG and MathML. Otherwise the entry is an error; it is never changed.
- **`tojson`** puts a value out as JSON, for scripts: `f({{ entry.senses|tojson }})`. `<`, `>`, `&`, `'` and U+2028 and U+2029 are written as `\uXXXX`, so that it can't end a script element or an attribute in single quotes.
- **`entry_link`** and **`res`** make `entry://` and `res://` links of a word or path. Characters that would break the link are percent-encoded.

**Numbers** are put out with the characters they have in the entry, and compared by their exact decimal value: `1.10 == 1.1`. Values of different kinds are never equal. `<` and the like are for two numbers or two texts, and an error otherwise. Lists and objects can't be compared.

**Scripts are the author's responsibility.** ODIX stores and gives back the JSON, follows these rules and escapes as described. Escaping for HTML doesn't make a value safe in a script, and neither the check of `markup` nor `tojson` makes a script harmless. A dictionary with scripts can do what an HTML dictionary with scripts can do.

#### When an entry can't be shown

A builder renders every entry and writes no file if one fails. A reader shows an entry that its views fail with in a plain form, its fields and values escaped, in an element with the attribute `data-odix-error`; the other entries of the page aren't affected. Readers limit what a view may do. The reference reader allows 20 million engine steps, 16 MB of HTML and 500 levels of includes and nesting; the builder allows less, so that what could be built can be shown.

#### Finding an entry again

Entry ids change with every rebuild. An application that keeps something with an entry in JSON, such as a user's edit, stores the file's UUID, the headword as displayed (`HWRD`), the `base_hash` and the **occurrence**: 0, or its number among the entries that have this headword and hash, in the file's order. In a later file with the same UUID, it is the entry of exactly this headword and hash with this occurrence, or the last of them when there are fewer. If none has the hash, the entry has changed: what was stored must not be applied to another one unasked. It is never looked for under other headwords.

A place in an entry, an anchor, is not part of this. The same entry can be reached at several places.

### Full-text indexing

Each type is reduced to plain text before tokenizing:

| Type | Text indexed |
| --- | --- |
| HTML | Body with tags removed |
| Compact HTML | Body after marker expansion, with tags removed |
| Markdown | Text from the parser's output, so syntax characters such as `#` and `*` are not indexed |
| Plain text | Body as is |
| JSON | The strings of the entry in their order, but not those in `no_search`, with a space between two that have none there. Of those in `markup`, the text without tags, comments, scripts and styles. Names of fields and numbers are not indexed. The views play no part. |

## Templates

Markup shared by every page or every entry is stored once in a `TMPL` section, and the reader wraps entries in it. Entry bodies then carry no repeated CSS, scripts or wrapper tags, and the apps can load CSS and scripts once per session.

### Parts

| Part | Name in `TMPL` | Inserted | Typical contents |
| --- | --- | --- | --- |
| Page head | `page_head` | Once, inside `<head>` | CSS, scripts, `<meta>` tags |
| Page body header | `body_header` | Once, at the start of `<body>` | Banner, opening wrapper tags |
| Page body footer | `body_footer` | Once, at the end of `<body>` | Deferred scripts, closing wrapper tags |
| Entry header | `entry_header` | Before each entry | Entry wrapper, headword line |
| Entry footer | `entry_footer` | After each entry | Closing tags, per-entry buttons |

Every part is optional; a missing part is empty.

### Page assembly

A page showing entries 1 to *n* is assembled as:

```
<!DOCTYPE html><html><head>{page_head}</head><body>
{body_header}
{entry_header} entry 1 {entry_footer}
...
{entry_header} entry n {entry_footer}
{body_footer}
</body></html>
```

Entry bodies are converted to HTML first: Markdown and plain text are rendered and compact HTML is expanded. Templates therefore work with every content type.

### Placeholders

The entry header and footer may use all four placeholders; page parts may use only `{{dict_title}}`.

| Placeholder | Value |
| --- | --- |
| `{{headword}}` | Display headword from `HWRD`, HTML-escaped |
| `{{entry_id}}` | Entry id in decimal |
| `{{anchor}}` | `e` followed by the entry id, a safe HTML id for linking to the entry on the page |
| `{{dict_title}}` | Title from `META`, HTML-escaped |

- Filling is one pass of string replacement. There are no conditions or loops.
- Unknown placeholders are left as written. A literal `{{` is written `&#123;&#123;`.

### Section layout

`TMPL` is one zstd frame. After decompression it holds a `u32` part count, then for each part a varint name length, the name in UTF-8, a varint body length and the body. Readers decompress it on first display, not on open. Unknown part names are ignored, so new parts can be added in a minor version.

Template text is not included in full-text search.

Converters either find the templates in the entries (shared head tags and the text every entry starts and ends with) or take them as given by the author. Given templates are stored as written, with links rewritten as in the entries, and the converter sets `"templates": "given"` in META `"source"`. Tools that rebuild the file, such as a merge or an export to source text, then keep the templates apart from the entries instead of finding them again. A tool that leaves out white space and comments that don't show notes the name of its rules there as `"minified"`.

### Display models

Readers may display entries in either of two ways. Entry scripts run in both, so a dictionary works the same either way.

|  | Full page per lookup | Shell page |
| --- | --- | --- |
| How | Assemble the whole page and load it into the web view for each lookup | Load the page head, body header and body footer once, then insert each lookup's entries with JavaScript |
| CSS and scripts in the page head | Parsed on every lookup | Parsed once per session |
| Page state between lookups | Reset | Kept |
| Best for | Simplicity | Speed |

The Rust core supports both. One call returns a complete page; another returns the shell page; a third returns a lookup's entries wrapped in the entry header and footer, as one HTML string.

An application may add its own HTML, CSS and scripts around the dictionary's parts, or put the parts in a page of its own, as long as the parts keep their order. Its default CSS goes before the page head, so that the dictionary's rules win. See [Page assembly for applications](page-assembly.md) for how the Rust core does this.

Rules for shell-page readers:

- Insert entries with `Range.createContextualFragment`, not `innerHTML`. Browsers skip scripts inserted through `innerHTML`; scripts in a contextual fragment run when it is inserted.
- Before inserting, set `async = false` on every script with a `src`. Scripts added this way otherwise load asynchronously and may run out of order.

In both models, the reader dispatches an `odix:entries` event on `document` once the entries are in place, with their ids in `event.detail.ids`. A full-page reader dispatches it once after load.

Guidance for dictionary authors: put scripts used by every entry in the page head, so they load once, and have them listen for `odix:entries`. A script needed by only one entry can stay inline in that entry.

## Table of contents

An optional `TOCS` section holds one or more navigation trees, such as Contents, Appendices or Topics. Each node has a title and can point to an entry. The reader can show the tree, jump to a node, and show where the current entry sits in it. Every step is a fixed-width read from the memory-mapped file.

### Pages

Front matter, usage guides and appendices are entries without headwords, called pages.

- Pages get entry ids after all headword entries, so the alphabetical order of headword entries is unaffected. `META` records `"page_count"`, and the header's entry count includes pages.
- `KEYS` has no keys for pages unless the builder adds them, for example so that typing "abbreviations" opens the abbreviations page.
- `HWRD` stores each page's title in its slot.
- Pages are stored in `BLKS` like any entry and are included in full-text search.

### Section layout

All parts are uncompressed and fixed-width, so no part needs parsing before use.

1. **Header, 24 bytes:** `u32` tree count, node count, slug count, entry-link count and string pool size, then 4 reserved bytes.
2. **Tree table, 8 bytes per tree:** `u32` root node index, `u32` name (string pool offset). The root node stands for the tree itself: it has depth 0, no target and no anchor, and its title is the name, at the same offset. An empty name means that the author gave none.
3. **Node table, 32 bytes per node,** in depth-first order. A node's whole subtree is the run of nodes after it with greater depth.
4. **Slug index:** pairs of `u32` slug offset and `u32` node index, sorted by slug bytes, for `toc://` links.
5. **Entry-link index:** pairs of `u32` entry id and `u32` node index, sorted by both, for breadcrumbs.
6. **String pool:** UTF-8 strings, each preceded by its length as a varint. Each string is there once, in the order in which the nodes first use them: title, anchor, slug.

Node record:

| Offset | Size | Field | Notes |
| --- | --- | --- | --- |
| 0 | 4 | Parent | Node index; `0xFFFFFFFF` for a root |
| 4 | 4 | First child | `0xFFFFFFFF` if none |
| 8 | 4 | Next sibling | `0xFFFFFFFF` if none |
| 12 | 4 | Target entry id | `0xFFFFFFFF` for a heading with no entry |
| 16 | 4 | Title | String pool offset |
| 20 | 4 | Anchor | String pool offset of an id inside the target entry; `0xFFFFFFFF` if none |
| 24 | 4 | Slug | String pool offset; `0xFFFFFFFF` if none |
| 28 | 2 | Depth | 0 for a root, at most 32 |
| 30 | 2 | Flags | Bit 0: expanded at the start; without it, collapsed. The other bits are 0. |

A tree of 100,000 nodes takes 3.2 MB of node records plus its strings, and opening it reads nothing until the reader shows it.

### Reader operations

- **Show a tree:** its name, then the children of its root. The root itself isn't shown as a node.
- **Show children:** follow first child, then next sibling.
- **Breadcrumbs for the current entry:** binary-search the entry-link index, then follow parent links up to the root.
- **Open a node:** load its target entry and scroll to its anchor. An HTML anchor is an element `id`; a Markdown anchor is a heading id written `{#id}`.

### Links

- `toc://<slug>` in any entry opens that node: its target entry if it has one, otherwise the node expanded in the tree.
- Slugs are ASCII letters, digits, `-` and `_`, unique within the file.

### Building

- Authors give their trees to the reference builder in a JSON file, [`<name>.toc.json`](toc-input.md), which names entries by words.
- MDX has no table of contents, so a converter makes none of its own. It may take over a contents file that comes with the source.
- A tool that rebuilds a file keeps its trees on their entries, whose ids change. A node whose entry is gone becomes a heading.

## Full-text index

Full-text search uses an inverted index built into the file: an FST of terms (`FTSI`) pointing to compressed postings lists (`FTSP`), plus a one-byte length per entry for ranking (`FTSN`). A query touches only the postings for its terms, never the entry bodies, except to check phrases.

### Tokenization

The tokenizer profile is declared in `META` next to the normalization profile. Only its name is stored; the name fixes the rules below, and a change to any of them gets a new name:

```json
"tokenizer": {
  "name": "odix-uax29-cjk2-1"
}
```

- Text is taken from entry bodies as described under Content types. Attribute values are not indexed.
- Words are split with Unicode word boundaries (UAX #29), then normalized with the same profile as headwords, so search and lookup agree.
- Chinese, Japanese and Korean text is indexed as overlapping character pairs, because UAX #29 doesn't split those scripts into words.
- No stopwords are removed. Dictionary users do search for words like "the".

### Terms (`FTSI`)

An FST mapping each normalized term to the byte offset of its postings in `FTSP`. Because it is an FST, prefix (`run*`) and fuzzy (`recieve~`) term expansion work exactly like headword lookup.

### Postings (`FTSP`)

Each term's postings list is:

1. Varint document frequency *df*.
2. Entry ids as gaps from the previous id, in groups of 128. Each group stores one byte for the bit width, then the 128 gaps bit-packed at that width.
3. Term frequencies in matching groups of 128, packed the same way.
4. A final partial group, with *df* mod 128 gaps and frequencies, as varints.
5. For lists longer than 1,024 entries, a skip table: the last entry id and byte offset of every eighth group, so intersections can jump ahead.

Bit-packed groups decode quickly with SIMD and are the standard approach in search engines such as Lucene.

### Length norms (`FTSN`)

BM25 ranking needs each entry's length. Storing exact lengths would cost 4 bytes per entry, so `FTSN` stores one byte: the length quantized on a logarithmic scale. Ranking barely changes and the section is 4 times smaller. It is the one lossy field in the format, and it is safe because ranking only needs approximate lengths.

The mapping: code *q* = round(16 × log2(1 + length)), capped at 255; readers decode with length ≈ 2^(*q* / 16) − 1.

### Query semantics

| Syntax | Meaning |
| --- | --- |
| `cold weather` | Entries containing both terms (AND) |
| `cold OR chilly` | Either term |
| `"in the cold"` | Phrase |
| `freez*` | Any term starting with `freez` |
| `recieve~` | Terms within the fuzzy policy's edit distance |
| `-slang` | Exclude entries containing the term |

- Results are ranked by BM25 with k1 = 1.2 and b = 0.75 unless the reader chooses otherwise.
- v1 stores no word positions. A phrase query intersects the postings of its terms, then checks the phrase by decompressing the candidate entries. Dictionary entries are short and candidate sets are usually small, so this saves the space a positional index would take. Whether to add positions is an open question.

## Resources

Images, audio, fonts and other media go in one or more standard ZIP files next to the `.odix` file, replacing MDD. Any ZIP tool can create, inspect or update them, and already-compressed media is read straight from the mapped file without copying.

### Pairing

- `META` lists the resource files in search order, for example `["example.res.zip", "example.audio.zip"]`. The first file containing a path wins.
- Each ZIP's archive comment is `ODIX-UUID=<uuid>`, matching the header's file UUID, so a reader can't pair a dictionary with the wrong resources.
- Resource files are optional at read time. A reader without the audio ZIP still shows text and images. This allows a smaller download with audio added later.

### Paths

- UTF-8 names with the ZIP UTF-8 flag (general purpose bit 11) set, normalized to NFC.
- Forward slashes, no leading `/`, no `..` segments, case-sensitive.
- ZIP64 is allowed and required above 4 GB or 65,535 members.

### Referencing from entries

- Entries refer to resources as `res://<path>`, for example `<img src="res://img/apple.webp">` or `<a href="res://audio/apple_uk.opus">`.
- The reader resolves the scheme itself, typically by serving it to its web view through a custom URL handler.
- The reader drops the link's query and fragment, decodes `%XX` and looks for exactly the resulting path. As an option for older dictionaries it may ignore case when there is no exact match; when several names then match, it reports that and chooses none.

### Compression of members

| Kind of file | ZIP method | Reason |
| --- | --- | --- |
| Already compressed: PNG, JPEG, WebP, AVIF, MP3, Ogg, Opus, WOFF2 | Stored (0) | Recompressing gains nothing; stored members can be read without copying |
| Text: CSS, JS, SVG, JSON | Deflate (8) | Supported by every ZIP reader |

Zstd inside ZIP (method 93) is not allowed in v1, because many ZIP libraries can't read it.

### Reader guidance

- Parse the central directory once on first use and keep a hash map from path to local header offset. For a ZIP with 100,000 members this is a one-off cost, and it can be skipped entirely when an entry has no resources.
- Serve stored members as slices of the memory-mapped ZIP.

## Author's data (`USER`)

`USER` holds data the dictionary's author wants to ship inside the file: anything from a few bytes to hundreds of megabytes, such as data for their own app, an index the format doesn't define or the sources of the dictionary. The format gives it no meaning. Readers may use it or ignore it, and it never changes how the file is read. Small properties belong in `META` `"custom"`; `USER` is for data too large to parse on every open.

The section is not critical, so a reader that doesn't know it ignores it. Nothing in it is read when the file is opened: the directory is parsed the first time an item is asked for, and an item's bytes only when it is read. A file with a large `USER` section opens as fast as one without it.

### Section layout

Integers are little-endian.

| Field | Size | Contents |
| --- | --- | --- |
| Item count | 4 | `u32` |
| Directory length | 4 | `u32`, in bytes |
| Directory | as given | One record per item, in byte order of the names (see below) |
| Data area | the rest | The stored bytes of each item, in directory order |

Each directory record is:

| Field | Contents |
| --- | --- |
| Name length | varint |
| Name | UTF-8 |
| Method | `u8`: `0` stored, `1` one zstd frame |
| Offset | varint, from the start of the data area |
| Stored length | varint |
| Size | varint, the item's own length (equal to the stored length when stored) |
| Checksum | `u64`, XXH3-64 of the item's own bytes |

- Names are relative paths with `/` between folders, so that a tool can write each item to a file: they are unique, not empty, at most 1024 bytes, and have no empty, `.` or `..` folder, no folder or file name ending in a space or a dot, no control character and none of `\ : * ? " < > |`.
- Builders compress an item with zstd when that saves at least a tenth of its size, and store it otherwise. A stored item can be served as a slice of the mapped file. Compressed frames carry their own checksum.
- Readers find an item by binary search over the names. They check an item's XXH3-64 in a verify command, not on every read.
- Tools that rebuild the file (a merge, an export to source text and a build from it) keep the section. A merge copies its bytes unchanged.

## Integrity, versioning and extensibility

Readers always check the header, check sections only on demand, and ignore optional sections they don't recognize. This keeps opening fast and lets the format grow without breaking old readers.

### Checksums

- **Header and section table:** CRC32C, checked on every open. It covers less than a page, so it costs microseconds.
- **Sections:** XXH3-64 per section in the section table. Readers check these when installing or downloading a file, or in a verify command, not on every open. Checking a large file in full would undo the constant-time open.
- **Content blocks:** zstd frames carry their own optional checksum. Builders should enable it so a damaged block fails on decompression instead of returning garbage.

### Versions

| Change | Version bump | Old readers |
| --- | --- | --- |
| New optional section | Minor | Ignore it |
| New field in `META` JSON | None | Ignore it |
| New required section, or a changed layout of an existing one | Major | Refuse the file |
| New normalization or tokenizer profile, or new rules for JSON or views | None, new name | Refuse if they don't know the name |

A section marked critical in the section table must be understood. A reader that meets an unknown critical section refuses the file rather than showing wrong results.

### Encryption hook (reserved)

Header flag bit 1 and section type `ENCR` are reserved for content protection. v0.1 defines no scheme. A likely design is per-block AES-256-GCM over `BLKS`, with the key delivered outside the file, leaving the headword and full-text indexes readable. Leaving indexes readable would expose the headword list, so this needs a decision.

### Builder output

Builds must be reproducible: the same input and settings produce the same bytes, except for the file UUID and creation time in `META`. This makes diffs and checksums meaningful.

`META` dates its file in ISO 8601 UTC. `"created"` is when the dictionary was first built and `"modified"` (optional, absent until the first change) is when its entries were last changed by a merge. A merge rebuilds the file from the old one with the changes applied, but it keeps the UUID, `"created"` and `"source"`, so the resource packages still pair and the file still says where it came from. Each merge is noted in `"source"` as an item of `"merges"` (the last 50 are kept): when it happened, the tool, the patch file names and the counts of replaced, added and deleted entries, notes and redirects. Readers may show `"modified"`, but they must not depend on it.

`"custom"` (optional) is a JSON object for the dictionary author's own properties, such as an edition, a publisher's id or settings for their own app. The format gives its keys no meaning: readers may use them or ignore them, and they never change how the file is read. Tools that rebuild the file (a merge, an export to source text and a build from it) keep the object as it is. New fields of the format are always added at the top level of `META`, never inside `"custom"`, so the author's keys can't clash with them. Every reader parses `META` when it opens the file, so keep `"custom"` small: a few kilobytes. Larger data belongs in the [`USER` section](#authors-data-user).

## Performance model and targets

ODIX gains most on opening and searching. MDX does work there that grows with dictionary size, while ODIX does a fixed amount of work or touches only the data that matches. Single lookups gain less, because both formats end with one block decompression.

### Cost per operation

| Operation | MDX 2.0 | ODIX |
| --- | --- | --- |
| Open | Decompress the key block table, add up record block sizes, and usually decompress every key block to build an in-memory index. Grows with key count. | Read one page and map the file. Fixed cost. |
| Memory after open | The reader's in-memory key index, growing with key count | Only the pages touched, held in the OS page cache |
| Exact lookup | Search key blocks, decompress one (zlib), scan it, map the offset to a record block, decompress about 64 KB (zlib) | Walk the FST without decompressing, binary-search `BIDX`, decompress about 16 KB (zstd) |
| Prefix list | Not in the format. Needs the reader's own index. | Stream an FST range |
| Fuzzy lookup | Not in the format. Scan every key. | Levenshtein automaton intersected with the FST |
| Full-text search | Not in the format. Decompress every record. | Read the postings of the query terms |
| Redirect | Two full lookups | One lookup; resolved at build time |

### Targets for v1

These are design targets for the reference reader, to be checked against the benchmark. "Laptop" means a recent mid-range machine; "phone" a mid-range Android phone. "Warm" means the pages are already in the OS cache.

| Operation | Laptop target | Phone target |
| --- | --- | --- |
| Open, any size | < 1 ms | < 5 ms |
| Exact lookup, block not cached | < 100 µs | < 500 µs |
| First 20 prefix completions, warm | < 0.5 ms | < 2 ms |
| Fuzzy lookup, edit distance 2, 1 million keys, warm | < 20 ms | < 80 ms |
| Two-word full-text search, 1 million entries, warm | < 20 ms | < 80 ms |
| File size, text only, vs the same dictionary's MDX | ≤ 100% | ≤ 100% |

File size includes the full-text index. Without it, ODIX is expected to be smaller than MDX; with it, staying at or below MDX size is the claim to test. If the index makes the file too large, builders can leave the full-text sections out, since they are optional.

## Conversion and benchmark plan

A converter turns an MDX/MDD pair into an ODIX file plus a resource ZIP. The benchmark then runs on a real MDX dictionary, comparing size and speed against a fair MDX baseline.

### Converter steps

1. **Read the MDX.** Parse versions 1.2 and 2.0 with an existing reader such as `readmdict`. Files encrypted with a registration code need that code.
2. **Resolve redirects.** Turn every `@@@LINK=` entry into a variant key on its final target, following chains to the end and reporting loops. A target may end in an anchor (`word#anchor`), but `#` can also be part of a headword (`C#`). So the whole target is looked for first. Only when nothing has it as its key, and something has the part before a `#`, is the rest an anchor, which goes into `ANCH`; with several `#`, the longest such word counts. In a chain the first anchor counts, the one nearest to the key that was looked up. A converter reports anchors that aren't in the entry, and may offer to leave all anchors out.
3. **Handle compact HTML and extract templates.** Keep compact MDX bodies as compact HTML, with the style table in `META`, or expand the markers to plain HTML. Move CSS and script links into the page head template, and move any prefix or suffix shared by every entry into the entry header or footer.
4. **Rewrite links.** Keep `entry://` links; rewrite `sound://` and relative file references to `res://` paths.
5. **Normalize and sort.** Normalize headwords, sort, assign entry ids, and merge keys that collide into `MULT` lists.
6. **Compress content.** Minify HTML, train the zstd dictionary on a sample, and pack blocks.
7. **Build indexes.** Write the headword FST, `HWRD`, `BIDX`, and, if enabled, the full-text sections.
8. **Convert MDD.** Extract every resource into the ZIP, storing media uncompressed and deflating text files.
9. **Check.** Look up every original headword in the ODIX file and compare its body with the MDX, after the expected rewrites.

### What we measure

| Measure | How |
| --- | --- |
| File size | `.odix` plus resource ZIP, against `.mdx` plus `.mdd`; also text only, and with and without full-text sections |
| Open time | Cold (OS cache dropped) and warm, median of 20 runs |
| Exact lookup | 10,000 random headwords; median and 99th-percentile latency |
| Prefix lookup | First 20 completions for 1,000 random 1–4 character prefixes |
| Fuzzy lookup | 1,000 headwords with one or two random edits; latency and whether the intended word is found |
| Full-text search | 200 one-, two- and three-word queries drawn from entry text |
| Build time | Total and per step |

### Baselines

Comparing against a slow MDX reader would overstate the gains. The benchmark uses two baselines:

- **Plain:** `readmdict`, as most Python tooling uses it.
- **Optimized:** an MDX reader with the usual speed fixes: a cached key index, a block cache and libdeflate. This shows what ODIX gains over the best MDX can do.

All three run on the same laptop, and lookups also on one Android phone.

## Benchmark results

The reference reader meets every laptop target, and ODIX is smaller than MDX on both test dictionaries without the full-text index. With the index, Dictionary A stays under MDX size (98%) but Dictionary B grows to 166%, so the index is the open size question. Run on Dec 3, 2026.

- **Dictionaries:** Dictionary A, a large English–Chinese learner's dictionary with audio (283,110 MDX keys: 64,858 entries and 218,252 `@@@LINK=` redirects; 1,245 MB MDD, 99% MP3). Dictionary B, an English–Chinese dictionary (135,046 entries, no MDD, no redirects). Both are commercial dictionaries and are not named here.
- **Machine:** Intel Core i7-9700 (8 cores), 20 GB RAM, Windows 11. No phone runs yet.
- **Build settings:** 16 KB blocks, 112 KB trained dictionary, zstd level 19, full-text index on.
- **Check:** after conversion, every MDX headword and every resolvable redirect was looked up in the ODIX file, and each body compared with the MDX after the link rewrites. Both dictionaries and 8 small test files had 0 failures. 344 Dictionary A redirects point at text containing HTML tags and match no key; they are faults in the source file and are reported, not converted.
- **Key order:** the shared C++ sorting module, in MdxBuilder mode, agreed with the key order the converter read: 0 of 283,109 Dictionary A pairs and 0 of 135,045 Dictionary B pairs out of order.
- **Conversion time:** Dictionary A 59 s, of which 30 s is zstd level 19 and 13 s the resource ZIP; Dictionary B 10 s.

### File size

Without the full-text index ODIX is 87% (Dictionary A) and 97% (Dictionary B) of the MDX. The index costs 21 MB on Dictionary A but 10.6 MB on Dictionary B, 68% of its MDX, because Chinese text is indexed as overlapping character pairs (428,409 terms).

| Dictionary | .mdx (MB) | .odix (MB) | .odix without full-text index (MB) | .mdd (MB) | .zip (MB) |
| --- | --: | --: | --: | --: | --: |
| Dictionary A | 184.4 | 181.6 (98%) | 160.6 (87%) | 1,244.9 | 1,330.7 (107%) |
| Dictionary B | 15.5 | 25.7 (166%) | 15.1 (97%) | — | — |

- **Templates:** each entry's leading `<link>` and `<script src>` tags were moved to the page head (6 distinct tags, taken from 64,659 of 64,858 Dictionary A entries). This cut Dictionary A's stored text from 707 MB to 675 MB but the file by only 0.7 MB, because the trained dictionary already compresses repeated tags well. No prefix or suffix was shared by every entry, so the entry header and footer stayed empty.
- **Resource ZIP:** 7% larger than the MDD. Storing MP3s uncompressed gives up the 3% MDD's zlib gains on them, and local and central-directory headers for 183,929 members add about 28 MB. Deflating MP3s would recover the 3% but lose reading stored members straight from the mapped file.

### Speed

ODIX opens about 2,700 times faster than the optimized MDX reader and is 2.5 to 2.7 times faster on a lookup with nothing cached. Fuzzy and full-text search, which MDX can only do by scanning, are 2 to 13,000 times faster. Medians on Dictionary A, 99th percentile in brackets; the Dictionary B figures are in the same order.

| Operation | Laptop target | ODIX | MDX, optimized | MDX, readmdict |
| --- | --: | --: | --: | --: |
| Open, warm | < 1 ms | 72 µs (86 µs) | 199 ms (215 ms) | 1.04 s (1.06 s) |
| Exact lookup + entry HTML, block not cached | < 100 µs | 20 µs (441 µs) | 54 µs (518 µs) | 260 µs (1.6 ms) |
| Browsing 20 neighbouring headwords | — | 9.2 µs (238 µs) | 5.1 µs (282 µs) | — |
| First 20 prefix completions | < 0.5 ms | 12 µs (31 µs) | 1.4 µs (3.7 µs) | 30 ms (57 ms) |
| Fuzzy lookup, policy distance | < 20 ms | 0.52 ms (1.0 ms) | 41 ms (58 ms) | — |
| Full-text search, 2 words | < 20 ms | 0.21 ms (4.2 ms) | 2.8 s, by scanning | — |

On Dictionary B: open 121 µs against 83 ms, lookup 14 µs against 34 µs, fuzzy 5.4 ms against 11.5 ms, 2-word full-text search 31 µs (12 ms) against 539 ms.

- **Baselines:** the optimized reader is Rust with libdeflate, a hash and sorted key index built at open, and a block cache with the same 512 KB budget as ODIX's (8 MDX blocks against 32 ODIX blocks). It wins on prefix completion and browsing only because it holds every key in memory after its 199 ms open. readmdict ran the same 10,000 lookups and 1,000 prefixes, with no cache.
- **Accuracy:** fuzzy lookup found the intended word as often as a full MDX key scan: 977 against 978 of 1,000 on Dictionary A, 988 against 988 on Dictionary B. Full-text queries all returned results.
- **Tail latency:** the 99th-percentile lookup (441 µs) is set by Dictionary A's largest entries, some over 100 KB, which get a block of their own.
- **Not measured:** cold open, because Windows cannot drop its file cache without admin tools. Phone timings were not taken for this benchmark; the prefix-search results below include a Pixel 6a.

### Block size and compact HTML

This answers open question 8. Dictionary A was built without the full-text index at four block sizes, and 10,000 uncached lookups were timed on each (medians).

| Block size | .odix size | Exact lookup + entry HTML, block not cached | Browsing 20 neighbours |
| --: | --: | --: | --: |
| 8 KB | 162.6 MB | 15.5 µs | 7.6 µs |
| **16 KB** | **160.6 MB** | **19.2 µs** | **8.3 µs** |
| 32 KB | 157.1 MB | 29.8 µs | 5.8 µs |
| 64 KB | 154.2 MB | 56.0 µs | 10.6 µs |

Keep 16 KB as the default. Going from 16 to 64 KB saves 4% of the file but triples the lookup time, and at 64 KB ODIX is no faster than MDX (59.6 µs on the same run). 8 KB buys 4 µs for 1% more file. The trained dictionary is what keeps small blocks compact, so the builder should still let a publisher pick 32 KB for size-sensitive files.

Compact HTML was compared on a small Chinese test file, the only one that uses the markers, converted both ways:

|  | Content blocks (BLKS) | Exact lookup, block not cached |
| --- | --: | --: |
| Compact markers kept | 0.55 MB | 39.8 µs |
| Expanded at conversion | 0.70 MB | 25.3 µs |

Keeping the markers saves 21% of block storage and costs about 15 µs per entry for expansion at read time. Both stay well inside the 100 µs target, so the converter keeps compact content as it is and `--expand-compact` stays an option.

### Clarifications and findings

Building the reader and converter settled some points the spec left open. Fold these into the sections they belong to before v0.2.

- **MULT values** in KEYS are byte offsets into the MULT section, not record indexes.
- **HWRD block offsets** count from the start of the HWRD section.
- **Postings layout:** document frequency first; then, only when df is over 1024, a skip table of (u32 last document id, u32 byte offset) per group; then groups of 128 with gaps and term frequencies interleaved, bit-packed, and a varint remainder. The first gap counts from 0.
- **Trailing whitespace:** the converter trims it from HTML entries. Without that, templates were not found, because entries differed only in trailing newlines.
- **Head tags:** the converter moves each entry's `<link>`, `<script>` and `<style>` head tags to the page head and removes duplicates by URL. Template extraction then works even when entries spell the same tag differently (`" />"` and `"/>"` on Dictionary B).
- **`sound://` links:** readers treat `sound://` as `res://`. Rewriting them at conversion is not enough, because dictionary scripts build `sound://` links at run time.
- **Single CJK character queries** in full-text search are treated as a prefix, since the bigram tokenizer has no unigram terms.
- **Redirects in MDX sources:** Dictionary A has 344 `@@@LINK=` redirects whose targets contain HTML and match no headword. These are faults in the source file; the converter reports them and drops them.
- **Key order:** the C++ sort module in DictTango found 0 keys out of order in either dictionary, so ODIX's own order agrees with MDX's for these files.

Still to measure:

- On the phone, single-dictionary lookup, fuzzy and full-text search. Group prefix search and the cold first keystroke were measured there; see below.
- Cold-open time on Windows, which needs a machine where the file cache can be dropped.
- The cost of the UniFFI and P/Invoke bindings, which are not written yet.

### Prefix lookup across dictionary groups

This tests completion while someone types, searching a whole group of dictionaries at once. It answers the question the single-dictionary prefix result left open: the 12 µs above is fine for one dictionary, but an app searches every dictionary in the group on every keystroke.

**Setup**

- **Dictionaries:** 90 of the 92 MDX files in a real collection, converted to ODIX. They cover English, Chinese, Cantonese, Thai and encyclopedias, from 0.01 MB to 641 MB. The groups of 10, 50 and 100 are nested and in random order. The 100 group repeats 10 files.
- **Typing sessions:** 950 sessions, 5,595 keystrokes in all. Each keystroke is one query: the text in the search box at that moment.
  - English words weighted by how often they appear in Dictionary A's text, one in three with a capital first letter.
  - Chinese words typed one character at a time.
  - Accented headwords and full-width letters, to exercise the non-ASCII normalization path.
  - Typos and backspaces.
- **Strategies:** every ODIX strategy must return the same thing, the first *limit* distinct normalized keys across the group, each with one display headword. The benchmark checks this on every keystroke, and all strategies matched on all of them.
  - `naive`: today's API. Each dictionary returns *limit* keys with headwords, then the lists are merged.
  - `late`: as `naive`, but headwords are decoded only for the final results.
  - `lazy`: a k-way merge of each dictionary's KEYS stream that stops after *limit* keys, with the final results' headwords decoded in one pass per HWRD block.
  - `parallel`: the lazy merge split over 4 threads.
  - `incremental`: the lazy merge plus reuse of earlier keystrokes. It skips dictionaries that had no match for a shorter prefix, and filters the previous list in memory when that list was complete.
- **MDX baselines:**
  - *In memory:* all keys decompressed at open and kept sorted. This is an upper bound on MDX speed.
  - *App-style:* modelled on DictTango's current reader. It keeps only the key-block index, and on every search decompresses a key block and binary-searches inside it. It applies the file's `StripKey` folding.
- **Machines:**
  - A Windows desktop with an i7-9700.
  - A Pixel 6a (Tensor) on Android 17. There the benchmark ran as a native arm64 binary over adb, using every second session (2,774 keystrokes).
  - All timings are single runs with a warm page cache unless noted.

**Results, limit 20** (median per keystroke, 99th percentile in brackets)

| Strategy | 10 dicts | 50 dicts | 100 dicts, desktop | 100 dicts, Pixel 6a |
| --- | --: | --: | --: | --: |
| `naive` | 101 µs | 289 µs | 540 µs (1.06 ms) | 699 µs (1.29 ms) |
| `late` | 63 µs | 174 µs | 335 µs (660 µs) | 437 µs (789 µs) |
| **`lazy`** | **31 µs** | **61 µs** | **100 µs (164 µs)** | **126 µs (185 µs)** |
| `parallel` | 72 µs | 71 µs | 107 µs (202 µs) | 292 µs (438 µs) |
| `incremental` | 33 µs | 56 µs | 83 µs (143 µs) | 102 µs (166 µs) |
| MDX in memory | 27 µs | 74 µs | 144 µs (368 µs) | not run |
| MDX app-style | 875 µs | 3.4 ms | 7.1 ms (8.6 ms) | 7.4 ms (8.2 ms) |

The 10 and 50 columns are desktop figures. With a limit of 100 at 100 dictionaries, `lazy` takes 195 µs on the desktop and 251 µs on the phone; `naive` takes 1.34 ms and 1.82 ms.

**Findings**

- **The lazy merge is 5.4 times faster than today's API at 100 dictionaries** and scales better: from 10 to 100 dictionaries its time triples, while `naive`'s grows five-fold. Its 99th percentile stays under 200 µs on both machines.
- **The phone is only about 25% slower than the desktop** for single-threaded work, so desktop results carry over.
- **Threads don't pay.** One keystroke is too short to split. On the phone, 4 threads are 2–4 times slower than one.
- **Reusing earlier keystrokes saves 15–20%.** On average 48 of 100 dictionaries still match each keystroke, because many Chinese dictionaries also hold English keys. Only 11% of keystrokes could be answered from memory.
- **Memory rules out the in-memory MDX reader.** For 100 dictionaries it needs 1.67 GB of heap and 15 s to open. ODIX needs 1 MB of heap and opens in 97 ms on the desktop and 70 ms on the phone.
  - On the phone, 50 dictionaries took 682 MB of heap and 7.6 s to open. There, with limit 20, ODIX and MDX had similar medians (106 µs and 113 µs) but ODIX had half MDX's 99th percentile (145 µs against 282 µs).
  - 100 dictionaries was not attempted on the phone, since it had only about 1.7 GB of RAM free.
- **The app-style MDX reader costs 7 ms per keystroke at 100 dictionaries**, almost all of it decompressing and parsing a key block in every dictionary (about 19,000 allocations per keystroke).
- **Allocations are the next cost to cut.** `lazy` still makes about 780 allocations per keystroke at 100 dictionaries, mostly from creating a key stream per dictionary and copying keys.
- **ODIX and MDX return different lists for some prefixes.** Where both lists were complete, they share 90–94% of keys once case and punctuation are ignored. The rest comes from MDX `StripKey`, which merges keys such as `re`, `re-` and `re.`, and from how each format lists redirect keys.

**Opening a group and the first keystroke, Pixel 6a**

| Group | Open, cold cache | First keystroke, cold cache | Reads from flash (major faults) | First keystroke, warm cache |
| --: | --: | --: | --: | --: |
| 10 | 20 ms | 32 ms | 52 | 158 µs |
| 50 | 91 ms | 58 ms | 146 | 322 µs |
| 100 | 169 ms | 81 ms | 220 | 681 µs |

For the cold columns, the page cache was dropped with `posix_fadvise(DONTNEED)` before each of 10 repetitions, with no other mapping of the files alive. The cold first keystroke costs about 2 flash reads per dictionary, at roughly 0.4 ms each. This is the case after a reboot, or after Android reclaims the memory, and it is well over a 16 ms frame.

**Recommendations for the reader API.** These change no on-disk structure.

1. **Add a group prefix search in the core** that does the lazy k-way merge and decodes headwords in batch. Bindings make one call per keystroke, never one per dictionary.
2. **Normalize the query once per distinct normalization profile** in the group, and merge on the normalized key bytes.
3. **Keep session state between keystrokes:** skip dictionaries that had no match for a shorter prefix, and filter a complete previous list in memory.
4. **Do not split one keystroke over threads.**
5. **Prefetch when a group opens:** in the background, `pread` KEYS, MULT and HWRD, smallest dictionaries first, and stop as soon as the user types. Do not rely on `madvise(WILLNEED)`, and do not prefetch only the FST root; both had no effect on the phone (see the next section). Still to test: a per-dictionary cap, or reading only KEYS, to bound the I/O for large collections.
6. **Cut allocations in the merge:** reuse stream and key buffers, and return results through a reusable buffer.

### Prefetching a group's lookup structures

This tests whether warming a group's lookup structures in the background, right after the group opens, removes the cold first-keystroke cost measured above. It was run on the Pixel 6a.

**Setup**

- **Cache:** before each of 6 repetitions, the page cache was dropped with `posix_fadvise(DONTNEED)`, with nothing else holding the files open.
- **Prefetch:** started on a background thread right after the group opened.
- **Delay:** the first keystroke (lazy merge, limit 20) came 0, 200, 500 or 1000 ms after opening.
- **Measured:**
  - The keystroke's own reads from flash, counted as major page faults on the keystroke thread with `getrusage(RUSAGE_THREAD)`.
  - Bytes the process read from storage, from `/proc/self/io`.

**Results, 100 dictionaries** (median first keystroke)

| Prefetch | Read from storage | 0 ms | 200 ms | 500 ms | 1000 ms |
| --- | --: | --: | --: | --: | --: |
| none | 27 MB | 73 ms | 150 ms | 149 ms | 154 ms |
| FST root: `madvise(WILLNEED)` on the last 64 KB of KEYS | 27 MB | 70 ms | 147 ms | 167 ms | 161 ms |
| FST root: `pread` of the last 64 KB of KEYS | 28 MB | 69 ms | 148 ms | 156 ms | 156 ms |
| `pread` of the last 1 MB of KEYS | 84 MB | 97 ms | 94 ms | 111 ms | 121 ms |
| `madvise(WILLNEED)` on all of KEYS, MULT and HWRD | 64 MB | 124 ms | 123 ms | 122 ms | 122 ms |
| Walk the FST 2 levels deep | 79 MB | 75 ms | 38 ms | 56 ms | 63 ms |
| Walk the FST 3 levels deep | 156 MB | 68 ms | 63 ms | 34 ms | 35 ms |
| `pread` of all of KEYS (about 310 ms) | 211 MB | 95 ms | 26 ms | 26 ms | 23 ms |
| **`pread` of KEYS, MULT and HWRD (about 520 ms)** | **323 MB** | 96 ms | 50 ms | **1.9 ms** | **6.4 ms** |

The 10 and 50 dictionary groups show the same pattern. Reading all three sections, 10 dictionaries need 79 MB and are ready in about 120 ms; 50 dictionaries need 159 MB and are ready in about 230 ms. Once the reads finish, the first keystroke takes 2–6 ms with no reads from flash.

**Findings**

- **Prefetching the FST root does not help.** With 100 dictionaries the keystroke made the same 82 reads from flash with or without it. Its reads are spread through KEYS and HWRD: the FST nodes under the first letter, then the HWRD blocks of the 20 results.
- **`madvise(WILLNEED)` is close to a no-op on this device.** Advising 64 MB of sections led to only a few extra MB of reads. Prefetch has to read the bytes explicitly, with `pread` or by touching the pages.
- **Reading KEYS, MULT and HWRD in full removes the cold cost** once the reads have finished: 1.9 ms against about 150 ms. Reading all of KEYS alone gets most of the way (about 25 ms) for two thirds of the I/O.
- **Prefetch competes with an immediate keystroke.** At 0 ms delay, a large prefetch makes the first keystroke slower (73 ms becomes about 96 ms).
- **An idle phone makes things worse.** With no prefetch, a keystroke 200 ms or more after opening took about twice as long as an immediate one (150 ms against 73 ms). This is probably the CPU and flash dropping into low-power states; it wasn't measured directly.
- **The cost is I/O.** Here, 323 MB per group open is mostly a few very large dictionaries, and it competes with the rest of the phone for page cache.

## Open questions

Six decisions remain before v1.0; questions 2 and 6 are decided. Each has a recommended answer that the benchmark or a review can overturn.

| # | Question | Options | Recommendation |
| --- | --- | --- | --- |
| 1 | How is the FST encoded? | Adopt the serialization of the Rust `fst` crate (0.4) as the standard; or write an independent byte-level spec | Adopt the crate format for v1. It is stable, documented and fast, and Python and C bindings exist. Write an independent spec for v2 if other implementations appear. |
| 2 | Which language for the reference implementation? | Rust core with C and Python bindings; Python only; C++ | Rust core, decided. One library serves the Android app (Kotlin) and the Windows WinUI 3 app (C#). See the platform plan below. |
| 3 | How should Chinese, Japanese, Korean and Thai be tokenized? | Character pairs; dictionary-based word splitting | Character pairs for Chinese, Japanese and Korean in v1. Thai needs word splitting; define it as a separate profile later. |
| 4 | Should full-text postings store word positions? | No positions, check phrases by scanning candidates; positional index | No positions in v1. Revisit if phrase queries miss the latency target. |
| 5 | Is content protection needed in v1? | Define the `ENCR` scheme now; leave it reserved | Leave it reserved unless a publisher needs it before launch. |
| 6 | Are entry formats other than HTML needed? | HTML only; also structured JSON entries | Decided: HTML, compact HTML, Markdown, plain text and JSON. See Content types. |
| 7 | What should the format be called? | Keep "LDX" and `.ldx`; choose another name | Decided: ODIX (Open Dictionary Index & Text). Dictionaries are `.odix` files and resources are standard `.zip` files. The header magic became ODIX (9 bytes), so the header fields moved 8 bytes later; everything after the header is unchanged. ODIX is the only supported format: files from the LDX design period are not read. |
| 8 | What is the default block size? | 8, 16 or 32 KB | Start at 16 KB and set the default from the benchmark results. |

### Platform plan

Both apps share one Rust reader library and keep their own interface code, so lookup and search behave the same on both.

| Layer | Android app | Windows app (WinUI 3, C#) |
| --- | --- | --- |
| Reader core | `odix-core` built as a `.so` per CPU type with cargo-ndk | `odix-core` built as a DLL for x64 and ARM64 |
| Binding to the app | Kotlin bindings generated by UniFFI | C# P/Invoke (`LibraryImport`) bindings generated by csbindgen |
| Opening files | For `content://` URIs, pass a file descriptor from `ParcelFileDescriptor` | Pass the file path; close the file before replacing it |
| Existing MDX code | The Kotlin MDX reader and the shared C++ sorting module stay for MDX files | The shared C++ sorting module stays for MDX files |

- The C# API should be coarse: one call returns a whole entry or a whole page of results. Each P/Invoke call has a fixed overhead, so many small calls per lookup would waste it.
- Strings cross the boundary as UTF-8 bytes and are decoded once on the C# side.
- ODIX files don't need the C++ sorting module, because their sort rules are declared in `META`. The module is still useful for testing the converter: its MDX key order should match the order the converter reads.

The Android app already ships the shared C++ module as native code, so its build already handles native libraries. The Rust `.so` is added the same way, next to the C++ one.
