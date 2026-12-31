# Page assembly for applications

How an application shows ODIX entries in a page with its own HTML, CSS and scripts. The dictionary side (template parts, placeholders, links, the `odix:entries` event) is defined in the [format specification](spec.md); this page describes the reference implementation, `odix_core::page` and the calls in [`odix.h`](../crates/odix-ffi/include/odix.h).

## Two ways, one engine

| | Pieces | Whole page |
|---|---|---|
| For | An application with a page of its own | An application without one, such as an editor's preview |
| Calls | `odix_page_part`, `odix_entries_fragment`, `odix_entries_event` | `odix_page` |
| The page's outline | The application's | The one below |
| `odix:entries` | The application adds it, or dispatches it when it knows the entries are in place | Always included, once the document has loaded |

The whole page is made of the same pieces. The Android library has the same calls under the names `page`, `entriesFragment`, `pagePart`, `entriesEvent`, `resourcePath` and `findResourceIgnoringCase`.

## Additions: `host_json`

What an application adds is data that it passes with each call: a `HostPage`, as JSON over the C API and JNI. There is nothing to register, and NULL adds nothing. Every field is optional; an unknown one is an error, so a misspelled slot doesn't go unnoticed.

```json
{
  "html_attrs": {"lang": "en"},
  "body_attrs": {"class": "dark"},
  "links": {"resource": "/res/", "sound": "/sound/", "entry": "/word/"},
  "extensions": [
    {"name": "app", "head_base": "<style>body{margin:8px}</style>", "body_end": "<script src=\"/app.js\"></script>"},
    {"name": "user", "head_user": "<style>h2{color:teal}</style>"}
  ]
}
```

To leave an extension out, don't put it in the list. Host text is never written to a dictionary, and the dictionary's parts never contain host text.

### Slots, in page order

| | Slot | From | For |
|---|---|---|---|
| 1 | `head_base` | Application | `<meta>` tags, configuration scripts, default CSS |
| 2 | `head_user` | Application | CSS over the base that still gives way to the dictionary's, such as the user's own |
| 3 | `page_head` | Dictionary | |
| 4 | `head_override` | Application | CSS meant to win over the page head |
| 5 | `body_start` | Application | |
| 6 | `body_header` | Dictionary | |
| 7 | `entries_start` | Application | |
| 8 | `entry_start` | Application | Before each entry |
| 9 | `entry_header`, entry, `entry_footer` | Dictionary | |
| 10 | `entry_end` | Application | After each entry |
| 11 | `entries_end` | Application | User comments |
| 12 | `body_footer` | Dictionary | |
| 13 | `body_end` | Application | Scripts |
| 14 | `odix:entries` script | Core | |

- Within a slot, extensions follow the order of the list.
- Slots are inserted as they are: links in them are not mapped. Only `entry_start` and `entry_end` have placeholders, the same four as the dictionary's entry header.
- An empty slot adds nothing, not even a line break.

### CSS order

At equal specificity the last rule wins, so the layers are, from weakest to strongest: application base, user CSS, dictionary, application override.

- This is the order of DictTango's own page. Its dark mode comes after the user's CSS and before the dictionary's, so on a whole page it belongs in `head_user`, in an extension after the user's.
- `head_override` is for rules that are meant to change the dictionary's look. A `<style>` inside an entry still comes later than it.
- For a page of your own, put `page_head` last in `<head>` to keep this order.

### Links

`links` says what the start of a link in the dictionary's HTML becomes; the rest of the link stays as written. It applies wherever the link is, scripts and styles included. A field left out leaves those links alone.

| Field | Replaces |
|---|---|
| `resource` | `res://`. `""` makes the links relative. |
| `sound` | `sound://`, and `res://` before a sound file (`mp3`, `wav`, `ogg`, `oga`, `opus`, `spx`, `m4a`, `aac`, `flac`, `amr`). Left out, sound files are treated as other resources. |
| `entry` | `entry://` |

Map each kind of link in one place only. An application that rewrites `entry://` itself leaves `entry` out.

## The entries fragment

`odix_entries_fragment` returns **finished** HTML: bodies converted, entry headers and footers filled in, links mapped, `entry_start` and `entry_end` in place. It holds none of the other slots and no page head.

`entries_html` of `odix_page` is such a fragment, as it was returned or edited by the application:

- NULL: the page shows the file's own entries.
- Anything else, also `""`: it goes into the page as it is. No links are mapped, no templates or placeholders are filled in, and `entry_start` and `entry_end` are not added again. The entries are not read from the file; `ids` are only what `odix:entries` reports.
- Make it with the same `host_json`. Not with `odix_entries_html`, whose page head would then be in the page twice.

`odix_entries_html` (page head and entries, links as stored) and `odix_entry_html` (one body) keep their output to the byte. Applications that store hashes of it go on using them for that. `odix_entries_html_with` gives what `odix_entries_html` gives for one entry, with another text in it.

## The `odix:entries` event

The event has one definition, in the core. `odix_entries_event(ids, len, script)` gives it in two forms:

- `script` = 1: a `<script>` element that dispatches it once the document has loaded. For a page that is loaded as a whole; put it anywhere in the body.
- `script` = 0: JavaScript that dispatches it when run. For an application that inserts entries into a loaded page, or that waits for something of its own first.

Use one of them for each lookup. A page from `odix_page` already has the first.

## Redirects to a place in an entry

`odix_anchor(d, query, id)` gives the place in an entry that a lookup leads to, for a redirect such as `@@@LINK=test#part2`: the `id` of an element, or "" for the entry's start. `query` is the word that was looked up, or the display headword of the row that was chosen.

The core puts nothing in the page for it. After the page has loaded, and the scripts that wait for `odix:entries` have run, the application scrolls there itself:

- With several entries, use the first in page order that has an anchor.
- Look for the id as it is, then with `%XX` decoded.
- When there is no such element, leave the page at its start.
- Pass the anchor to the page's script as a JSON string. It comes from the dictionary, so never put it into HTML or a script unescaped.

## Resource paths

`odix_resource_path` turns a requested link (`res://…`, `sound://…` or relative) into the path in the resource ZIP: without query and fragment, `%XX` decoded, in NFC. It refuses other schemes and paths with `..`.

Paths are case-sensitive, as the format says: look for exactly that name. An application may choose to accept older dictionaries whose links don't match their files. It then calls `odix_find_resource_ignoring_case` with the ZIP's names, only after the exact lookup has failed. When several names differ only in case, the call fails and lists them; no file is chosen.

## From Rust

`PageContent` is plain data (title, templates, entries) and doesn't depend on the reader. `Odix::page_content` fills it from a file; an editor fills it from unsaved entries, and another format's reader can do the same:

```rust
let content = PageContent {
    title: "My dictionary".into(),
    templates: Cow::Borrowed(&templates),
    entries: vec![PageEntry { id: 0, headword: "cat".into(), html: unsaved.into() }],
};
let page = content.assemble(&host);
```

`html` is HTML with links as an ODIX file has them. `render::body_to_html` converts Markdown, text and compact HTML; an entry in JSON needs the dictionary's views, so a `Renderer` makes its HTML (one that fails comes in a plain form with `data-odix-error`); `odix_tools::links::rewrite` turns MDict's relative and `sound://` links into `res://`.

## Example: three applications

```jsonc
// DictTango and the Windows app: pieces, in their own html_begin / html_end pages.
// odix_page_part and odix_entries_fragment, each with
{"links": {"resource": "", "sound": "sound://"}}

// ODIX Studio: the whole page, from unsaved entries, with its own preview script.
{"links": {"resource": "/res/", "sound": "/sound/", "entry": "/word/"},
 "extensions": [{"name": "studio", "body_end": "<script src=\"/studio/preview.js\"></script>"}]}
```
