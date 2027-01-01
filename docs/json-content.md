# JSON as a content type

**Status: phases 1 to 5 are built:** JSON entries can be stored, read, searched, built, exported, verified and merged, dictionary projects and ODIX Studio can hold them, and both apps show, search and edit them. The rules are in the [format specification](spec.md#json) and, for projects, in the [project format](project-format.md), which count where they differ from this; this document says why they are as they are, and what is still to come. The last of the [phases](#phases) isn't started. [Phase 0](#phase-0) was a prototype on the branch `json-phase-0`, which is local: it is not published in this repository and not merged.

A dictionary's entries can be JSON, stored in the `.odix` file and made into HTML when they are shown. The author chooses the fields and writes the templates, here called **views**. ODIX has no schema of its own.

## How it fits what exists

Two content types already work this way: compact HTML and Markdown are stored in their own form and made into HTML by `render::body_to_html` at reading time. JSON is a third. Keys, redirects, anchors, blocks, the zstd dictionary, resources and `USER` don't look into an entry and stay as they are.

Three things are new:

- Rendering needs more than the entry: the views and the headword.
- Rendering can fail.
- An entry is no longer known by its HTML. It gets an [identity](#entry-identity) and, apart from that, a [content hash](#normal-form-and-hash).

```text
BLKS ──► JSON ──► view ──► HTML ──► entry header and footer, links ──► page
          │                         (page.rs, unchanged)
          ├──► base_hash
          └──► text for search
```

## The file

| Part | Change |
|---|---|
| `META` `content` | A new value, `"json"` |
| `META` `json` | New, required for JSON: the names of the rules for the [normal form](#normal-form-and-hash) and for the views, and which [fields](#fields-a-program-needs-to-know) mean something to a program |
| `VIEW` | A new section, **critical**, required for JSON and not allowed otherwise |
| `BLKS`, `BIDX`, `ZDIC`, `KEYS`, … | None |
| Header | None. The version stays 1.0. |

**Why a critical section.** Today's readers check critical sections before they read `META`. Without one they call the file corrupt (`unknown variant json`). With one they say `unsupported ODIX file: critical section VIEW`. Both were tried. An app that doesn't know JSON can't open the file, so it can't damage it in a merge either.

**`VIEW`** is one zstd frame, read when the first entry is shown, as `TMPL` is. Its parts are laid out as in `TMPL`: `entry.html`, which must exist, the files it includes, and optionally `schema.json`. Unknown parts are ignored.

**The rules of the views are named in `META`** (`json.views`, `odix-view-1`), not in `VIEW`. A reader refuses rules that it doesn't know when it opens the file, as it does with an unknown normalization profile, and opening must not decompress anything.

`TMPL` keeps its meaning. Its five parts are filled by plain replacement and go around the HTML that a view made. Existing templates may hold `{%`, so they must never go through the engine.

## Normal form and hash

The rules are called `odix-json-1`. The writer, the merge, projects and the apps use one function for them.

### What an entry may be

An entry is one JSON object as RFC 8259 defines it, in UTF-8. The writer and the merge refuse the following, with line and column:

- anything but an object at the top, or anything after it
- comments, commas at the end, `NaN`, `01`, `+1`, `.5`: whatever RFC 8259 doesn't allow
- a byte order mark (an importer takes it away before)
- the same field twice in one object. Names are compared after their escapes are read, so `"a"` and `"\u0061"` are the same.
- half a surrogate pair, such as `"\ud83d"` alone
- `\u0000`, which HTML can't hold
- more than 128 levels of objects and lists

### The normal form

**Take away every space, tab, line feed and carriage return that is outside a string. Change nothing else.**

| Kept as it is | So these are different texts |
|---|---|
| Order of fields | `{"a":1,"b":2}` and `{"b":2,"a":1}` |
| Numbers | `1.1`, `1.10`, `11e-1` |
| White space in a string | `"x y"` and `"x  y"` |
| Escapes, with their upper and lower case | `"é"`, `"\u00e9"` and `"\u00E9"`; `"/"` and `"\/"` |
| Unicode in a string, which is not normalized | `é` as one character, and as `e` with U+0301 |

Making the normal form of a normal form changes nothing. This is not JSON Canonicalization (RFC 8785), which sorts fields and rewrites numbers and strings.

The file holds the normal form. A reader hashes what is stored and never has to normalize; `verify` checks that it is normal.

### The hash

`base_hash` is **XXH3-64 with seed 0 over the bytes of the normal form**, as 16 lowercase hex digits, the most significant first. This is the function that the other content types use for their HTML.

| Typed | Stored | `base_hash` |
|---|---|---|
| `{}` | `{}` | `1349cde127705c16` |
| `{"a":1}` | `{"a":1}` | `c5e3762ffc8453c6` |
| `{ "a" : 1 }` and a line break | `{"a":1}` | `c5e3762ffc8453c6` |
| `{"a":1.1}` | `{"a":1.1}` | `44fb9b37cf9ae1ca` |
| `{"a":1.10}` | `{"a":1.10}` | `79a1b1777276755f` |
| `{"a":"é"}` (U+00E9) | the same | `6eb1cbd073e2514e` |
| `{"a":"\u00e9"}` | the same | `e3eee6e53f35ffa3` |
| `{"a":"\u00E9"}` | the same | `4de1569503a406b4` |
| `{"a":1,"b":2}` | the same | `3ff4022eda96ecf8` |
| `{"b":2,"a":1}` | the same | `89d97decbadaf830` |

These become tests. In the trial, 200,000 random entries with random white space all gave the normal form of the same entry without any.

**What this means for authors.** A script that writes `é` one day and `\u00e9` the next changes the hash of every such entry, and users' edits no longer fit. Studio, the importer and the apps never rewrite a token that nobody changed. For other programs, the documentation has to say so.

**What the hash is not.** It says whether a text is the same. It is no protection against someone who wants two texts to have one hash, and by itself it doesn't say which entry is meant.

**Never through a general JSON value.** Reading an entry with an ordinary library and writing it again can change the order, turn `1.10` into `1.1` and rewrite escapes.

Leaving out the white space also makes the file smaller: 12.3 MB instead of 13.2 MB for 30,000 made-up entries.

## Entry identity

Four things that must be kept apart:

| | Says | Made of | Changes when |
|---|---|---|---|
| **Content hash** | whether the text is the same | the normal form | the text changes |
| **Entry identity** | which entry is meant | dictionary, headword, content hash, occurrence | the entry's text or headword changes |
| **Location** | which place in an entry | an identity and an anchor | either changes |
| **Entry id** | where it is in this file | a number | any rebuild. Never to be stored. |

### The parts of the identity

- **Dictionary:** the UUID in the header. A merge keeps it, and a project gives all its builds the same one. (`odix-cli build` from source text makes a new one each time, also with `--like`. A dictionary that is published again and again should be a project.) Inside an app, its own record of the dictionary stands for it.
- **Headword:** the display headword from `HWRD`, byte for byte. Not the normalized key, not the word that was typed, not the redirect that led there, and not a field in the JSON that happens to hold it.
- **Content hash:** `base_hash`.
- **Occurrence:** 0, unless the dictionary has the same headword with the same JSON several times. Then it counts these, in the order of the file. The build remarks on them, because they are nearly always a mistake.

With the identity goes a **hint**, which isn't part of it: the entry's place among all entries of its headword. It helps to propose an entry after the text has changed.

### Why the anchor isn't part of it

An anchor says where to open an entry, not which entry it is. `operate` leads to `run#run-v-2`, and `run` leads to the same entry. If the anchor were part of the identity, an edit made after looking up `operate` would be missing when the entry is opened as `run`.

Also, anchors are `id`s in the HTML that a view makes. As a part of the identity they would bind users' edits to the views again, which the content hash has just ended.

So whatever means a place stores a **location**: a bookmark of one sense, a link, a note at a sense if there ever is one. When the anchor is gone, the entry opens at its start, as redirects do today.

### Finding an entry again

One function in the core for the apps, `Odix::find_entry`. The merge follows the same rules on its own list of entries, because the changes before in the same patch count:

1. Take the entries with exactly this headword. None: **gone**.
2. Of these, take those with the content hash. If there are any, the one that the occurrence names, or the last of them when there are fewer now: **found**.
3. Otherwise **changed**, with the entry at the hint's place as a proposal.

Only *found* applies an edit. For *changed* and *gone*, the edit stays stored, isn't shown in the page, and is listed for the user to look at. Nothing is searched for under other headwords: that would read the whole dictionary, and equal JSON there is no sign of the same entry.

| What happened | Result |
|---|---|
| The views changed, or other entries did | found |
| An entry of the same headword was added before it | found; only the hint is wrong |
| `gray` and `grey` both hold `{"see":"colour"}`, and `gray` was edited | `grey` is untouched |
| The author corrected the entry | changed |
| The headword was renamed | gone |

### The other content types keep their way

HTML, compact HTML, Markdown, plain text and MDX edits go on being found by the apps' hash alone. What is stored today isn't good enough for more: on Windows an edit of an MDX entry holds the word that was looked up, which may be a redirect, and on Android the place is counted among the entries of the open page.

## Fields a program needs to know

```json
"json": {
  "rules": "odix-json-1",
  "views": "odix-view-1",
  "no_search": ["/**/id", "/pronunciation/audio", "/illustrations/*/resource"],
  "markup": ["/**/definition"],
  "words": ["/relatedWords/antonyms/*", "/**/synonyms/*", "/**/entry"]
}
```

The three lists are optional. They describe the data for search, checks and renaming. **They never change what a view puts out or what is hashed.**

### Pointers

They are JSON Pointers (RFC 6901) with two additions: `*` is any one field or item, and `**` is any number of levels, also none. So `/**/id` means every `id`, also the one at the top. `~0`, `~1` and `~2` stand for `~`, `/` and `*` in a name.

- **`no_search` and `markup`** are for the value that a pointer names **and everything in it**.
- **`words`** is only for strings that the pointer names itself. For a list of words, write `/synonyms/*`.
- The order in a list, and naming something twice, mean nothing. There are no exceptions ("all but this").
- A pointer that can't be read is an error. One that fits nothing in the whole dictionary is a remark, because it is probably misspelled.

### No list wins over another

Each list answers a question of its own:

| | Question |
|---|---|
| `no_search` | Is this string left out of search? |
| `markup` | Is this string HTML? |
| `words` | Is this whole string the name of an entry? |

So a string can be in several:

| In | Search | Links that are checked and renamed |
|---|---|---|
| none | the string | none |
| `markup` | the string without tags, attributes, comments, scripts and styles, entities read | `entry://` and `res://` in it |
| `words` | the string | the string itself |
| `no_search` | nothing | none |
| `no_search`, `markup` | nothing | `entry://` and `res://` in it |
| `no_search`, `words` | nothing | the string itself |
| `markup`, `words`, with or without `no_search` | **error** | **error** |

The last is an error in the build because a string can't be HTML and a bare word at once. The writer says which entry and which pointers. This can only be seen in the data, since `/**/entry` and `/note` may or may not meet.

### In detail

- **Search takes only strings.** Names of fields, numbers, `true`, `false` and `null` are not text. A year that should be found must be a string.
- The strings come in the order of the entry, each one apart from the next: a space goes between them where neither has one there. A phrase may go over the border of two neighbouring strings, as it may over HTML elements today. With nodes this is needed: `["to ", {"b": "run"}, " fast"]`.
- A string in `words` may have an anchor: `run#run-v-2`. It means what it means in a redirect: `#` starts an anchor only when nothing has the whole string as its key.
- **The list `markup` and the filter `markup` belong together, but neither switches on the other.** The build checks that strings in the list [stand by themselves](#markup), as the filter does. If a view uses the filter for a field that isn't in the list, it shows correctly, but search also finds the names of the tags. ODIX can't notice this.
- A tag of the author's own separates words in search, as it does in HTML entries today. `<b>`, `<span>` and others like them don't.
- Renaming an entry changes the string, or the link in it, and no other byte of the entry.

## Rendering

### Where the engine goes

A new crate, `odix-view`, holds the JSON reader, the engine and the taking out of text. `odix-core` uses it, and through it both apps, Studio, the preview on a phone and `odix-cli`. It knows nothing of files, so Studio can render unsaved text.

`body_to_html(content, body, styles)` becomes a `Renderer`, made once for each dictionary, with `html(headword, body) -> Result`. It keeps the compiled views; compiling three took 0.06 ms.

**Its own JSON reader** is needed for the [rules](#normal-form-and-hash). It also avoids a trap: `serde_json` keeps the order of fields only with a feature that Cargo would switch on for the whole workspace, and that would change the order in `META` of every file we build.

### The rules of `odix-view-1`

MiniJinja is the engine, but the format names our rules, not the engine. What a view may use is a small part of Jinja:

| | |
|---|---|
| Variables | `entry` and `headword` |
| Tags | `if`, `for` with `loop`, `set` with a value, `with`, `include` with a fixed name |
| Filters | `markup`, `tojson`, `entry_link`, `res`, `items`, `join`, `length`, `first`, `last`, `default` |
| Tests | `is defined`, `is string`, `is sequence`, `is mapping` |
| Comparisons | `==`, `!=`, `<`, `<=`, `>`, `>=`, `in`, `not in`, two values at a time |
| Logic | `and`, `or`, `not`, and `a if b else c` |

- **Everything put out is escaped for HTML,** wherever it stands. There are two exceptions, and the view has to ask for them: `markup` puts out [markup](#markup) as it is written, and `tojson` puts out JSON for [scripts](#scripts).
- **A missing field** can be tested, looped over and given a default. Putting it out is an error, and so is putting out a list or an object.
- **Numbers, `true` and `false` come out as they are written,** and numbers are compared by their exact value. See [Numbers](#numbers).
- **A view can't calculate:** `+`, `-`, `*`, `/`, `//`, `%` and `**` are refused. What an entry should show stands in the entry.
- **A view sees only its own entry.** It has no dates, random numbers, files or other entries.
- **Links aren't rewritten** when the file is built, neither in views nor in markup: that would change the entry. They are written as `entry://` and `res://`.
- Everything else is refused when the view is read, by a check of our own: `extends`, `block`, `import`, `macro`, `autoescape`, `filter`, `raw`, `safe`, and also `~` (it would write `true` as `True`), objects written in a view, `recursive` loops and every call such as `range(3)` or `loop.cycle(…)`. MiniJinja can't leave all of them out.
- **The engine starts empty** and gets only the filters and tests above. What the check might miss does nothing.

**Structured nodes** need nothing more. A field may hold `["to ", {"b": "run"}]`, and a view that includes itself gives the nodes their meaning.

### Markup

A string is text unless both sides say otherwise: META names it in `markup`, for search and links, and the view puts it out with `markup`.

**`markup` changes nothing.** What the author wrote comes out byte for byte, or the entry is an error. ODIX never renames a tag, never turns one into `span` or `div`, and never drops one.

- **Any tag is accepted:** those of HTML, SVG and MathML, and the author's own. So are all attributes, any nesting, comments, `<canvas>` and `<script>`. There is no list of tags.
- So selectors, `querySelectorAll`, custom elements, observers and other code of the dictionary find what the author wrote:

```html
<handwriting data-word="…">
    <canvas id="strokeCanvas"></canvas>
</handwriting>
```

**What is checked is only that the string stands by itself,** so that it can't swallow what the view or the next entry puts after it. Tags are read by the rules of the HTML Standard, so that ODIX and the browser agree on where each one ends. An error is:

| | Example |
|---|---|
| A tag that isn't closed, or closed in the wrong order. Tags that HTML lets one leave out must be written. | `<b>a`, `<b><i>a</b></i>` |
| `/>` on a tag that HTML doesn't know as empty. The browser ignores the `/`, and the tag stays open. | `<handwriting/>` |
| A tag, comment, script or value in quotes that doesn't end | `<a href="x>`, `<!-- a` |
| `html`, `head`, `body`, `frameset`, `plaintext`, `<!doctype>` | They change the page around the entry. |

The browser still has its own rules for the tags it knows. It drops a `<tr>` outside a table, for example, as in any HTML.

This check says nothing about security. See [Who is responsible for what](#who-is-responsible-for-what).

### Scripts

A view may hold scripts and may put values into them. ODIX doesn't forbid it, and doesn't look into them.

**Escaping for HTML doesn't make a value safe or right in a script.** A script doesn't read `&#39;` as `'`, so `'{{ entry.word }}'` gives other text than the author wrote, and `\` or a line break can break the script.

For values in scripts there is `tojson`. Its result is a JavaScript value, so no quotes go around it:

```html
<script>
viewModel.entryList.push({ word: {{ e.Word|tojson }}, senses: {{ e.Defs|tojson }} });
</script>
```

- It takes any value of the entry, also lists and objects. A missing field is an error, as when it is put out.
- `<`, `>`, `&`, `'` and the two line ends of Unicode are written as `\u003c` and so on. So a value can't end the script element, and the result may also stand in an attribute in **single** quotes: `data-entry='{{ e|tojson }}'`.
- Numbers keep their characters: `1.10` is `1.10` in the script. What JavaScript makes of it is JavaScript's: `1.1`.
- It makes data and nothing else. What the script does with it, such as putting it into `innerHTML`, is the author's.

Its use is optional. Without a filter, a value in a script is escaped for HTML, like everywhere else. That is enough for a word or number of which the author knows that it has no such characters.

### Who is responsible for what

| ODIX | The author of the dictionary |
|---|---|
| JSON is stored and read back in its [normal form](#normal-form-and-hash), with every token as it was written | What is in the entries |
| Views do what these rules say, the same in every program | The views |
| What is escaped, and how, is fixed: for HTML always, as markup or JSON when the view asks for it | Which filter fits a place |
| Markup comes out as it is written, or the entry is an error | What the markup does in the page |
| The [limits](#limits) keep a view from hanging the app | **Scripts: what they do and whether they are safe** |

A dictionary with scripts can do what an HTML dictionary with scripts can do today, no less and no more. Neither the check of the markup nor `tojson` makes a script harmless. The same holds for a patch: it can change markup, as a patch for an HTML dictionary can.

### Numbers

A number has two sides, and they never mix:

| | What counts | `1.10` and `1.1` |
|---|---|---|
| Stored, in the normal form, in the hash, and put out | The characters the author wrote | Different |
| Compared in a view, and tested with `if` | The exact decimal value | Equal |

No number becomes a text on the way, and none goes through a binary fraction (`f64`). So `0.10000000000000000001 > 0.1` is true. Comparing never changes an entry or its hash.

**What a comparison gives:**

| Values | `==`, `!=` | `<`, `<=`, `>`, `>=` |
|---|---|---|
| Two numbers, in any form | By value: `1.10 == 1.1`, `1e3 == 1000`, `-0 == 0` | By value: `10.50 > 9.50` |
| Two texts | The same characters | By code points: `"10" < "9"`, because the author wrote texts |
| Two of `true`, `false`, `null` | The same | **Error** |
| Two lists or two objects | **Error** | **Error** |
| Different kinds, such as `10` and `"10"` | Never equal | **Error** |
| A missing field and a value | Never equal | **Error** |

- `in` looks in a list by these rules for `==`, in a text for a text, and in an object for the name of a field. Anything else is an error. In a missing field there is nothing.
- With `if`, only zero is false, however it is written.
- An error is one like any other in a view: the build stops and names the entry, the view and the line, and a reader shows the [plain view](#when-rendering-fails).
- A number that isn't a plain integer can't be the index of a list; there is no such item.
- A number in a view is written as in JSON. `0x10` and `1_000` are refused.
- To keep a comparison short, a number over 1,000 characters or with an exponent over 64 bits can't be compared. This is an error too. Both can be put out.

**How.** MiniJinja's own comparison always gives an answer, also for values that have no order, and can't report an error. So it never gets one: the check that reads the views turns each comparison into a call of a function of ours. Authors write ordinary Jinja, and the language doesn't grow. The function only has to know numbers as JSON writes them, so another program that reads ODIX can do the same with any decimal type.

**No warning is needed in the build,** because there is no form of a number that gives a wrong answer.

### When rendering fails

The build renders every entry. If some are wrong, it writes no file and names the first 20, in the order of the entries: those that aren't JSON, those with wrong markup and those that a view fails with. A reader can still meet a failure, with a user's own edit for example. Today one entry that can't be read makes the whole page fail. For JSON, the reader shows that entry with a **built-in plain view** instead: the fields and their values, escaped, in an element with `data-odix-error`. `odix-cli verify` and the editors ask for the error itself.

### Limits

| | Reader | Build and editors |
|---|---|---|
| Engine steps | 20 million | A quarter of it |
| HTML of an entry | 16 MB | A quarter |
| Includes and nesting | The engine's 500 levels, about 20 senses inside one another with the views of the tests | 400 |

The gap is there because MiniJinja doesn't promise that a step costs the same in the next version. An entry that could be built must not fail after an update.

### Locks

`entry_html` renders while it holds the lock of the block cache, for every content type. Rendering must move out: copy the entry, release the lock, render. This changes no output, and Markdown and compact HTML gain too.

## Hashes and users' edits

| Content | `base_hash` |
|---|---|
| HTML, compact HTML, Markdown, plain text | XXH3-64 of the entry's HTML, **as today** |
| JSON | XXH3-64 of the [normal form](#normal-form-and-hash) |

So changing a view, or updating the engine, touches no user's edit. This is the strongest reason for JSON in the file. With JSON made into HTML by the build, any change of a template loses the edits of every entry it touches.

Three things in the apps have to follow:

1. **The apps have a hash of their own,** SHA-256 of `odix_entries_html` with the page head in it. For JSON they must not use it, or a view still loses the edits.
2. **An edit is found by the [identity](#entry-identity),** not by a hash alone. Both apps do the latter today: two words with the same JSON would share an edit, and hiding one would hide both. The hash also decides there which entries on a page are the same one; for JSON the entry id does.
3. **Keep the original with the edit.** The apps store only the hash of what was edited. If the edit also holds the entry's JSON as it was, a later version can join both changes field by field when the dictionary is updated. Without it, that is never possible for edits made until then.

## Merging

- A JSON Lines change has `json` instead of `html`: `{"op":"replace","headword":"run","json":"{…}","base_hash":"…"}`. It is a **string** with the entry's text. As an object, the libraries that read and write the patch would change it.
- The entry is found as described under [Finding an entry again](#finding-an-entry-again), with `headword` and `base_hash`. `index` is the hint, and chooses if several are equal; if it names none of these, the change is a conflict. So a homograph that was added in the meantime is no conflict any more. With `base_hash`, `index` is the place in the file before the merge, so it goes on naming the same entry after others were deleted. Without `base_hash`, `index` and the headword work as for the other content types, for which nothing changes.
- `add` works the same way. `redirect` and `unlink` don't change, and `delete` finds its entry as `replace` does. When it takes one of several, the redirects of the headword stay.
- A change with `html` for a JSON dictionary is an error and nothing is written, as with plain text today, and so are notes. A change with `json` for any other dictionary is an error too.
- The merge checks each new entry, takes out the white space and renders it. One that can't be rendered is a conflict, which `--force` doesn't apply either, because the writer would refuse the file. In a source text patch, a headword with a wrong entry stays as it was.
- `VIEW` and `META` `json` are carried through `merge`, `export` and `build --like`. Views never come from the entries: looking for markup that all entries share is for HTML only, as today.

## Search

The index is made from the strings in the JSON, never from the HTML.

- **It doesn't depend on the views,** so changing them doesn't make the index wrong.
- **It is faster than rendering:** 0.06 s for 30,000 made-up entries, against 1.3 s. It isn't as fast as HTML entries are today: in the prototype, `odix_scan` takes 1.6 times as long as with the same entries in HTML, and a phrase of common words 1.3 times. It reads each entry into a tree first, which can be left out.
- **It found the same words** on those entries, apart from the headword, which is a key anyway. Words that only a view adds, such as "Synonyms", are not found; that is an improvement.
- Field names are never indexed. Without `no_search`, ids and file names would be.

The index, the check of phrases and `odix_scan` must take the text out with one function. Today each of them renders and strips for itself.

A word whose letters are spread over nodes, `["un", {"b": "do"}]`, is found only by its parts.

## Library calls

In `odix.h`, and the same in JNI and in the sample app's copy of `OdixNative`. They work for every content type:

| Call | For |
|---|---|
| `odix_entry_ref(d, id)` | An entry's identity as one row: headword, hash, occurrence, and the hint |
| `odix_find_entry(d, ref, id)` | 0 found, 1 changed (`id` is a proposal), 2 gone |
| `odix_entry_source(d, id)` | The entry as it is stored |
| `odix_entry_text(d, id)` | Its text, as search sees it |
| `odix_entries_html_with(d, id, headword, source)` | What `odix_entries_html` gives for one entry, with other text: a user's edit |
| `odix_check_source(d, headword, source)` | NULL, or the error with its place, for an editor: what a merge would say |
| `odix_format_json(text, indent)` | Formatting, without changing a token |

`odix_entry_html`, `odix_entries_html`, `odix_page` and `odix_entries_fragment` render JSON themselves. For the other content types their output doesn't change by a byte.

## The programs

### Writer and `odix-cli`

`source_content` knows `Format="Json"`, so MDict source text can hold JSON entries. `build --views <folder>`, and `export` writes the folder. `info` shows the rules' name, and `verify` checks and renders every entry. An import from JSON Lines, which takes the headword and the redirects from fields that are named, isn't part of phase 1.

### Projects and Studio

- `views/` is a folder beside `templates/`. Snapshots and the build's list of files know it. Undo covers it as little as the templates.
- The database keeps the text as it was typed, with its line breaks. `BodyRules::built_text` takes the white space out, so `body_hash` is the `base_hash`, as with HTML. These rules are called `odix-body-json-1`.
- An import lays every entry out in lines. Otherwise one would be a single line in the editor.
- Text that isn't JSON yet can be saved. Only a build refuses it, as it refuses a mistake in a view.
- Studio edits JSON in Monaco, with formatting, errors at their place and the preview of unsaved text. Views are on the tab of the templates. Errors and the HTML come from `odix-view`, never from Monaco.
- If the project has a schema, Studio's editor and the check use it. The check has the crate `jsonschema`, without its parts that read files or the network, and only `odix-project` links it, so the apps don't get it.
- Replacing in many entries leaves out those that would stop being JSON. Renaming follows `words`, and links in the strings of `markup`.
- Moving shared markup, minifying and patches of HTML don't apply.
- `layout` already means the white space of HTML entries in `odix-project`. This is why the templates are called views.

### DictTango, Android and Windows

- **Showing** needs nothing but the new library, because both apps ask for `entries_html`.
- **Editing** is of the JSON, in lines as `odix_format_json` lays it out: what is wrong with it stands below the editor while it is typed, with its place, and a preview shows the page, with its scripts. There is no visual editor. Only what `odix_check_source` accepts can be saved, and it is kept as it was typed.
- **The tables of both apps** have three new columns: the kind of content, the original JSON and the occurrence. The hint is in the column that held the entry's place. Rows from before are HTML.
- **An edit counts only in a dictionary whose entries are of its kind.** What an earlier edition with other entries left is kept, but not shown or merged.
- **Two edits never share an entry.** When the dictionary has fewer equal entries than before, each of them takes the edit of one, the lowest occurrence first. The edits left over count as changed.
- **An edit of an entry that has changed** is offered by the editor on the entry that the hint proposes, together with the original and the entry as it is now. Saving it there makes an edit of that entry and deletes the old one.
- **A merge** takes the edits that are found. It leaves out those that the dictionary, as it is now, doesn't accept any more, and keeps them.
- Android's search with Java's regular expressions looks at the text of the entries, as the library's own search does. Its list of the characters used goes on reading the HTML: fonts are made from it, and they have to show what the views add.
- Both apps list all edits of a dictionary, for every content type, those that aren't shown first and with the reason.

## Changing the views later

- **Rules:** a view that needs something new needs `odix-view-2`. Readers go on knowing the old rules. Fixed examples with their expected HTML pin what `odix-view-1` does, and run before MiniJinja is updated.
- **Views of a dictionary:** a new build. Because nothing else in the file depends on them, a small tool could later exchange the `VIEW` section alone.

## What it costs

- **Part of the format is a template language.** Whoever writes another ODIX reader needs these rules. The small set keeps that possible.
- **Users need new apps first.** A JSON dictionary doesn't open in any version of today.
- **A mistake in a view shows on the reader's device,** and needs a new file to repair.
- **Size and time:**

| | |
|---|---|
| One entry of 1.1 KB, read and rendered | 0.04 ms |
| One entry of 4.6 MB | 0.2 s |
| The apps' libraries | See [Results](#results) |

These are from a trial on a desktop computer with made-up entries. On a phone nothing was measured.

**Views don't make a dictionary safer.** See [Who is responsible for what](#who-is-responsible-for-what).

## Phases

| | What | Done when |
|---|---|---|
| **0** | The whole way from source to page as a prototype, see [below](#phase-0) | Every point there is met, or this design is changed |
| **1**, built | `odix-view`; content type, `VIEW`, hash, text and lock in the reader; writer; `build`, `export`, `info`, `verify` | `export` then `build` gives the same file. HTML, compact HTML, Markdown and text give the same bytes as before. |
| **2**, built | `merge` and patches; library calls | A merge keeps every entry it doesn't change, byte for byte. A failed or cancelled one changes nothing. |
| **3**, built | Both apps **show and search** JSON, and don't edit it. Release. | Both show the entries of phase 0 as `odix-cli` renders them |
| **4**, built | Projects and Studio | A project's build equals what `build` makes of the same source |
| **5**, built | Editing in both apps, with the original kept | Changing a view keeps the edits; two words with equal JSON keep theirs apart |
| **6** | Later, if wanted: joining edits field by field, schemas in the apps, exchanging views alone | |

Phase 3 comes before 4, so that readers can open JSON dictionaries by the time authors can easily make them.

## Phase 0

A prototype of the whole way, not only of the views:

```text
source ──► Writer ──► .odix file ──► Reader ──► renderer ──► page, through the C API and JNI
```

It is made on a local branch of its own that is neither published nor merged. Phase 1 starts from `main` and takes over what proved right. It covers no merge, no Studio and no editing.

### With what

- **The entry `run`** with variants: no optional fields, other fields altogether, nodes, HTML in texts, senses in senses, several homographs, equal JSON under two words and twice under one.
- **A real source,** kept outside the repository. Nothing from it goes into tests, documents or commit messages.
- **100,000 made-up entries,** and one of several megabytes.
- **Wrong input:** every case under [What an entry may be](#what-an-entry-may-be), views that use what isn't allowed or never end, and a file with a damaged `VIEW`.

### The new way

| | Passed when |
|---|---|
| **Storage** | What the reader returns is the normal form of the source, byte for byte, for every entry; the hashes are those in the table above |
| **Rendering** | The C API, JNI and the command line give the same HTML as the fixed examples |
| **Page** | Entry header and footer, links, media and a redirect with an anchor work as for HTML |
| **Search** | Words, phrases and `odix_scan` find entries as the table of the three lists says, and ids don't turn up |
| **Identity** | Every row of the table under [Finding an entry again](#finding-an-entry-again) comes true after a rebuild |
| **Views changed** | Only `VIEW` and dates differ in the file; all hashes stay |
| **Failure** | An entry that can't be rendered shows in the plain view, and the others on the page are right |
| **Threads** | Many threads on one handle give the same HTML as one, and none waits for another's rendering |
| **Same input, same bytes** | Two builds differ only in UUID and dates |

### What exists must stay as it is

The comparison is with the commit before the change and with the libraries that the apps carry now. It is made for **HTML, compact HTML, Markdown and plain text**, each with and without templates, a full-text index, redirects with anchors and `USER` data, and for the MDX files among the tests.

| | Passed when |
|---|---|
| **New writer** | The same source gives the same file as the old writer, except UUID and dates |
| **New reader, old files** | `odix_entry_html`, `odix_entries_html`, `odix_page`, `odix_entry_hash`, lookups, `odix_search` and `odix_scan` give the same bytes for every entry |
| **Old reader, new files** | The same, for the four old types |
| **Old reader, JSON file** | Refused as `unsupported`: by the command line, by `odix_ffi.dll` and by the Android library. The apps go on working with the other dictionaries. |
| **Edits in the apps** | Edits made before the change still show, because both hashes are the same |
| **Export and merge** | The same results as before |
| **Existing tests** | All pass, unchanged |

Rendering outside the lock touches all types, so this comparison also covers it.

### On devices

Measured on this computer and on at least one older phone. The limits are proposals:

| | Limit |
|---|---|
| Opening a file | Not slower than an HTML file of the same size |
| First entry, with compiling the views | 50 ms on the phone |
| Another usual entry | 16 ms on the phone |
| The largest entry, and senses 40 deep | No crash, also on a thread with a small stack |
| Growth of the library | Known for each CPU type |

### What comes out

A report with these results and the changes to this design. If the real source needs rules that `odix-view-1` doesn't have, they are decided then, before anything is released.

### Results

The prototype (on a local branch, not published) covers the way from source text to the page, with `odix-cli`, the C API and JNI. All 276 tests pass, the older ones unchanged.

| | Result |
|---|---|
| Storage, page, search, identity, views changed, failure, threads, same input | **Met,** with made-up entries. They are tests now. |
| Rendering | **Met.** The core, the C API, JNI (in Java on Windows and on the phone) and the command line give the same HTML. |
| Existing content types | **Met:** 15 dictionaries of the four types and from MDX, 146 comparisons with the version before and with the library in the Windows app, none different |
| Old reader, JSON file | **Met** for the command line, both Windows libraries, and on the phone the library in the Android app. They refuse the file and go on reading others. |
| A real source | **Met,** see [below](#a-real-source) |
| Devices | **Met** on one phone, see [below](#on-a-phone). Not tried on a device: the libraries for armeabi-v7a and x86. |

Measured on this computer with 100,000 made-up entries, 3.6 KB of source each:

| | JSON | The same entries as HTML |
|---|---|---|
| File | 93 MB | 109 MB |
| Building | 35 s | 37 s |
| Opening | 0.2 ms | 0.2 ms |
| First entry | 0.33 ms | 0.10 ms |
| Another entry | 0.11 ms | 0.03 ms |
| An entry with 2.7 MB of HTML | 65 ms | 6 ms |

The apps' libraries, built the same way before and after:

| | Before | With JSON |
|---|---|---|
| Android, arm64-v8a | 5.07 MB | 5.81 MB |
| Android, armeabi-v7a | 3.75 MB | 4.23 MB |
| Android, x86 | 5.73 MB | 6.66 MB |
| Windows | 5.35 MB | 6.29 MB |

The Android libraries were measured before numbers were compared exactly. With that, the one for arm64-v8a has 5.84 MB.

#### A real source

A dictionary of 67,457 entries and 4,786 redirects, 21 MB of JSON that another program made, with a Mustache template by its author. It stays outside the repository.

- **67,453 entries were built, and not one character of them was changed.** `export` gives back the same bytes. They hold 9 tags of the source's own in 4,531 places, and 8 of them are whole pages of HTML.
- The other 4 are HTML pages and no JSON, three of them with scripts. As one string of markup in an entry they come out byte for byte too.
- **Every page is the same for a browser as with the author's template.** Edge read each entry twice, once from the author's template and once from ODIX, and compared the two trees: 2 million elements with their names, attributes, nesting and text, none different. The scripts, with values by `tojson`, were run and got the values of the source for every entry.
- One difference is wanted, and was allowed for in this comparison: Mustache looks for a missing field one level above, so 112 entries repeated a number or word class of the sense above.
- **Search is right:** 400 phrases with 10,696 hits, and 25 scans, compared with a plain search through the source. Nothing was missing or too much. Ids and names of fields aren't found.
- `export` then `build` gives the same entries, keys, views and index.
- The file has 12.5 MB, with the entries as HTML 14.1 MB. It is built in 3 to 7 s.

What it showed:

- **A list of allowed tags was wrong.** The first version of `markup` had one and refused the source's own tags, so they had been turned into `span` for the first trial. That would have broken the author's styles and scripts.
- **Authors put values into scripts.** This one did in all but 7 entries. `tojson` came from that.
- **Real sources have many errors of one kind.** A build that names one at a time takes many runs.

#### On a phone

A Pixel 6a with Android 17, through JNI, in ms. On the right only the phone's four slow cores were used, to be nearer to an older phone. HTML is the same dictionary with the library before the change. Each file had been read before, so this isn't the first reading from storage.

| | JSON | HTML | JSON, slow cores | HTML, slow cores | Limit |
|---|---|---|---|---|---|
| Opening | 0.03 | 0.03 | 0.12 | 0.11 | as HTML |
| First entry, with compiling the views | 0.21 | 0.08 | 0.99 | 0.36 | 50 |
| Another entry | 0.04 | 0.02 | 0.21 | 0.10 | 16 |
| The largest real entry | 0.25 | 0.06 | 1.2 | 0.26 | 16 |
| A made-up entry of 2.5 MB of HTML | 86 | | 575 | | no crash |
| A phrase | 0.13 | 0.14 | 0.44 | 0.65 | |
| `odix_scan` through all entries | 398 | 231 | 2,216 | 1,287 | |

- All 67,453 pages and hashes are the same as on Windows. (The measurements on the phone were made with the first version of `markup`.)
- **Nothing crashed,** also on a thread that asked for a stack of 16 KB: 20, 40 and 60 senses in one another, and a view that includes itself for ever. What is too deep shows in the plain view.
- **How deep senses may be:** with the views of the tests, a build accepts 16 levels, and a reader shows at least 20. Each level takes several steps of the engine's limit of 500, which can't be raised without another library. The real source has 2 levels.

**What the prototype changed in this design:** the rules of the views are named in `META`; one space goes between strings only where there is none; more things are refused in views; `markup` has no list of tags and changes nothing; `tojson` is new; numbers are compared by us and not by the engine, which gave wrong answers for decimals and exponents; searching is not faster than with HTML. When entries are wrong, the build names the first 20.

## Decided

| | Decision | Why |
|---|---|---|
| 1 | The anchor is not part of an entry's identity, only of a location. | Otherwise one entry reached in two ways would have two sets of edits. |
| 2 | Search takes strings only, no numbers. | Else every frequency and number of a sense is found. |
| 3 | One string in both `markup` and `words` is an error in the build. | A silent rule would hide a mistake in the pointers. |
| 4 | HTML, compact HTML, Markdown, plain text and MDX keep the way their edits are found today. | Anything else would put existing edits at risk. |
| 5 | Numbers are compared by their exact value, or the comparison is an error. They are never compared as texts. | A warning would miss some wrong comparisons, and a wrong answer shows nowhere. |
| 6 | Markup comes out as the author wrote it. ODIX never renames or drops a tag, and there is no list of allowed ones. | Styles, scripts and custom elements depend on the names, attributes and nesting. |
| 7 | Views may put values into scripts. `tojson` is offered for it, and escaping for HTML is never said to be enough. | Authors keep control of their scripts, and are responsible for them. |
| 8 | A build names the first 20 wrong entries. | Real sources have many errors of one kind. |
| 9 | The filter that puts out markup is called `markup`, as the list in `META` is. In the prototype it was `inline`. | It takes any markup, also blocks and whole pages. |

## To decide

Nothing at the moment.

Left for later: importing JSON Lines.
