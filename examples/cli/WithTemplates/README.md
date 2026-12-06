# Building ODIX dictionaries with templates

These examples build small dictionaries from MDict source text with `odix-cli build` and put
the markup shared by every page or entry in the file's `TMPL` section once, as
[templates](../../../README.md#templates).

A template folder holds up to five HTML files, one per part. `build` finds them by these names:

| File | Inserted | Placeholders |
|---|---|---|
| `page_head.html` | Inside `<head>`: CSS, scripts, `<meta>` | `{{dict_title}}` |
| `body_header.html` | Once, at the start of `<body>` | `{{dict_title}}` |
| `body_footer.html` | Once, at the end of `<body>` | `{{dict_title}}` |
| `entry_header.html` | Before each entry | `{{headword}}`, `{{entry_id}}`, `{{anchor}}`, `{{dict_title}}` |
| `entry_footer.html` | After each entry | the same |

A page with entries 1 to *n* is assembled as:

```text
<!DOCTYPE html><html><head><meta charset="utf-8">{page_head}</head><body>
{body_header}
{entry_header} entry 1 {entry_footer}
…
{entry_header} entry n {entry_footer}
{body_footer}
</body></html>
```

Things to know:

- **Files:** any part can be left out, but the folder needs at least one. Files are UTF-8; a BOM
  and the line breaks at the end of a file are dropped.
- **Links:** they are rewritten as in the entries, so `href="fruit.css"` becomes
  `res://fruit.css`, served from the dictionary's `<name>.res.zip`.
- **Placeholders:** the reader fills them in, HTML-escaped. `{{anchor}}` is `e` followed by the
  entry id, a safe `id` for linking to the entry on the page.
- **Which folder `build` uses:** `--templates <folder>` if given. Without it, the
  `<first source name>.templates` folder beside the source, if there is one. Then the templates
  of the `--like` file. With none of these, `build` finds templates in the entries itself (example 4).

## Running them

Build `odix-cli` first. From the workspace root:

```bash
cargo build --release -p odix-tools
```

Each example has a `build.sh` (Linux, macOS, Git Bash) and a `build.bat` (Windows) that write
into its `out/` folder. They run `ODIX_CLI` if it is set, otherwise `odix-cli` on the `PATH`,
otherwise the workspace's `target/release` or `target/debug` build.

```bash
bash 01-html-cards/build.sh
```

```bat
01-html-cards\build.bat
```

`odix-cli lookup <x.odix> <word> --page` prints the page a reader assembles. The scripts save
some of these pages as `out/*.html`. A browser shows them without their styles, because
`res://` links only work in a reader.

## The examples

### 1. [`01-html-cards`](01-html-cards): every part

HTML entries (`fruit.txt`) shown as cards, with all five parts in `templates/`:
- **Page head:** links a style sheet and a script from `res/`.
- **Body header and footer:** open and close a `<main>` wrapper.
- **Entry header:** opens the card and writes the headword with `{{headword}}`.
- **Entry footer:** adds the dictionary title with `{{dict_title}}` and closes the card.

The entries themselves hold only their own content.

```bash
odix-cli build fruit.txt -o out/fruit.odix --title "Fruit Glossary" --languages en \
  --templates templates --resources res
odix-cli lookup out/fruit.odix apples --page
```

`res/fruit.js` listens for `odix:entries`, the event readers dispatch once a lookup's entries are
on the page.

### 2. [`02-markdown`](02-markdown): CSS for Markdown

Markdown has no class attributes or wrappers, and `build` never finds templates in Markdown or
text entries, so given templates are how such a dictionary gets its look. The style sheet is
inline in `page_head.html`, so no resource ZIP is needed.

```bash
odix-cli build terms.txt -o out/terms.odix --format markdown --title "Computing Terms" \
  --templates templates
odix-cli lookup out/terms.odix indexes --page
```

### 3. [`03-round-trip`](03-round-trip): the folder beside the source, export and merge

`phrases.templates/` sits beside `phrases.txt`, so `build` uses it with no option and reports
`Templates from phrases.templates`.
- **Export:** a dictionary built from given templates is written as bare entries plus
  `phrases.templates/`, next to `phrases.txt` and `phrases.meta.json`.
- **Build again:** building the exported text gives the same pages.
- **Merge:** `merge` replaces an entry and keeps the templates as they were.

```bash
odix-cli build phrases.txt -o out/phrases.odix --title "Travel Phrases" --languages en,zh-Hans
odix-cli export out/phrases.odix -o out/edit/phrases.txt
odix-cli build out/edit/phrases.txt -o out/again/phrases.odix
odix-cli merge out/phrases.odix patch.txt --no-backup
```

### 4. [`04-found-in-entries`](04-found-in-entries): without a template folder

Here every entry starts with the same `<link>` and `<div class="entry">` and ends with `</div>`,
as converted MDict dictionaries often do. Without given templates, `build` finds them in the
entries:
- **Page head:** the `<link>` moves there.
- **Entry header and footer:** the text every entry starts and ends with moves there.

`odix-cli info` reports them as `found in the entries`, and `--no-templates` leaves them in the
entries. `given/` holds the same dictionary switched to given templates: the parts as files in
`given/templates`, and the entries without them in `given/colours.txt`. The script builds that
too, with `--templates given/templates`.

Found templates are only ever the text the entries already share. They hold no placeholders,
there is no body header or footer, and an export puts them back into every entry. For anything
more, give them.

## How this relates to the format

- **Storage:** the five parts are stored in `TMPL` as written (after link rewriting). The
  entries are stored without them.
- **The `given` marker:** META `source.templates` is `"given"`, which tells `export` and `merge`
  to keep the templates apart from the entries.
- **Rendering:** readers render pages the same way whether templates were given or found. See
  Templates in the [specification](../../../docs/spec.md).
