# Input format for contents trees

**Status: all four [steps](#steps) are built:** everything `odix-cli` does with trees, the library calls, the trees in both apps, and the editor in ODIX Studio. The [specification](spec.md#table-of-contents) says how trees are stored in the `TOCS` section; this document says how an author gives them to the builder, in a JSON file, `<name>.toc.json`, and what each tool does with it. [`examples/cli/ContentsTrees`](../examples/cli/ContentsTrees) has files to try it with.

## Contents files of the apps

Both DictTango apps showed a contents tree in Reading Mode before there was `TOCS`, for every kind of dictionary, and still do. They read it from a file:

```json
{"title": "", "children": [
  {"title": "Fruit", "entry": "fruit", "seq": 0, "children": [
    {"title": "Apples", "entry": "apple", "seq": 0, "children": []}
  ]}
]}
```

It is `<name>.toc.json` beside the dictionary, or `_table_of_content.json` or `<name>.toc.json` in its resources. The same places may have an `.ncx` file, the contents of an EPUB 2 book. The Windows app's EPUB converter writes `_table_of_content.json`.

| | Android | Windows |
|---|---|---|
| Trees | One. The outermost object is not shown, and neither is its title. | The same |
| Title | Plain text | Plain text |
| Node with children | A tap opens or closes it; a separate icon opens its entry | A click opens its entry; the arrow opens or closes it |
| At the start | Everything closed | Everything closed |
| `entry` | A word to look up; the first entry found is shown | The same |
| `word#anchor` | Looked up whole, so it is not found | Split at the first `#`, so `C#` opens `C` |
| The entry being read | Not shown in the tree | The first node whose `entry` is exactly its headword is selected |
| `seq` | Ignored in JSON; siblings in NCX are sorted by `playOrder` | Ignored |
| JSON and NCX both in the resources | JSON wins | NCX wins |

Android has a second kind: the user names an entry that holds a contents list, and its HTML is shown in the side panel. That is a setting of the user, not part of the dictionary, and stays as it is.

What follows from this:

- **Such files exist,** so the new format must read them as they are.
- **Words are looked up at each tap.** A wrong one is noticed only by the reader. `TOCS` holds entry ids, so a build finds it.
- **Three things can't be said in such a file:** a place in an entry (reliably), which of several entries with one headword is meant, and more than one tree.

## The file

UTF-8 JSON, with or without a byte order mark. **A file with one tree is the apps' format with a few more fields,** which the apps ignore. So it also works as it is beside a dictionary in an app that doesn't know `TOCS`.

```json
{
  "title": "Contents",
  "children": [
    {"title": "How to use this dictionary", "entry": "guide", "slug": "guide"},
    {"title": "Grammar", "slug": "grammar", "expanded": true, "children": [
      {"title": "Irregular verbs", "entry": "verbs", "anchor": "irregular"},
      {"title": "The bank of a river", "entry": "bank", "index": 1},
      {"entry": "C#"}
    ]}
  ]
}
```

Several trees go in a list, each in the form above:

```json
{"trees": [
  {"title": "Contents", "children": [{"entry": "guide"}]},
  {"title": "Topics", "slug": "topics", "children": [{"title": "Animals", "children": [{"entry": "cat"}]}]}
]}
```

It is an object and not a bare list so that today's apps read it as an empty tree instead of failing.

### A tree

| Field | Meaning |
|---|---|
| `title` | The name the reader shows for the tree. May be left out when there is only one; the app then uses its own word for "Contents". |
| `slug` | Optional, for links, see below |
| `children` | Its nodes, in the order they are shown |

### A node

| Field | Meaning |
|---|---|
| `title` | Plain text, never HTML. Line breaks and runs of spaces become one space. Without it, the headword of the entry. |
| `entry` | The word whose entry the node opens. Without it, the node is a heading. |
| `index` | Which of the entries with this headword, from 0. Without it, the first. |
| `anchor` | The `id` of an element in the entry, without the `#` |
| `slug` | A name for links, `toc://<slug>`: ASCII letters, digits, `-` and `_`, unique in the file |
| `expanded` | `true`: open at the start. Without it, closed, as in both apps today. |
| `children` | The nodes below it |

- `null` and an empty string are the same as leaving a field out, because the apps' files have both. So is an empty `children`.
- `seq` is accepted and ignored. **The order of the file is the order of the tree.**
- The same entry may be in any number of places.

### Which entry is meant

`entry` is looked up by the dictionary's own [key rules](../README.md#keys), and the first result of the lookup is the entry. So `entry` may also be a redirect.

1. **A `#`** is part of the word when something has the whole text as its key. Otherwise the longest part before a `#` that is a key is the word, and the rest is the anchor. This is the rule of `@@@LINK=` (`anchors.rs`), and there must not be a second one.
2. **With `anchor`,** `entry` is always a whole word, as `target` is in a patch.
3. **A redirect's own anchor** counts when the node has none.
4. **`index`** counts the entries whose headword is spelled exactly as that of the entry found, in the order lookups show them. It is the `index` of the patches for `merge`.

`odix-cli export` always writes the exact headword, the anchor in its own field, and `index` only where it isn't 0. Headwords spelled as typed come first in a lookup, so this leads back to the same entry.

### When something is wrong

Like a redirect that leads nowhere, a node that leads nowhere is reported and doesn't stop a build.

| Reported; the build goes on | Stops the build, with line and column where JSON has them |
|---|---|
| `entry` isn't found: the node keeps its title, or else the word, and becomes a heading | Not JSON, or a field of the wrong type |
| `index` is too high: the first entry is taken | `trees` and `children` in one object |
| The entry has no element with this anchor: it is kept, because a script may make the element. When another entry of the headword has the element, the report gives the `index` to write. | A `slug` with other characters, or used twice |
| `index` or `anchor` without `entry`, or a node with neither `title` nor `entry` | More than 32 levels |
| A field nobody knows: it is left out | |

The report counts each kind and names the first 20, by their path in the tree (`Grammar › Irregular verbs`).

The limit of 32 levels is for readers, which walk trees recursively.

### NCX files

Wherever a file is named, it may also be the contents of an EPUB 2 book, with a name that ends in `.ncx`. Such files are read, never written.

- `navLabel` becomes `title` and the `src` of `content` becomes `entry`, as in the apps. `docTitle` is the title of the tree.
- Nodes stay in the order of the file, whatever `playOrder` says. Android sorts by it; the two are the same in files that follow the format.
- Nothing else of the file is used, and the `DOCTYPE` isn't fetched.

## What each tool does

| Command | Trees |
|---|---|
| `build` | `--toc <file>`, else `<first source name>.toc.json`, else those of the `--like` file. The same order as for templates and user data. `--no-toc` makes none. |
| `export` | Writes `<name>.toc.json` when the file has trees. `build` then makes the same section, byte for byte. It doesn't overwrite such a file without `--force`, because it may be the author's. |
| `convert` | `--toc <file>`, else what the apps would find, see below. `--no-toc` makes none. |
| `merge` | Keeps the trees, see below |
| `project …` | See [below](#in-a-project) |
| `info` | The trees with their titles and numbers of nodes |
| `verify` | Every index and offset is inside its table, parents and depths fit together, both indexes are sorted and complete, every entry id exists |

### `convert`

It looks where the apps look, in Android's order: `<name>.toc.json` and `<name>.toc.ncx` beside the MDX, then in its resources `_table_of_content.json`, `<name>.toc.json`, `_table_of_content.ncx` and `<name>.toc.ncx`. The first one counts.

- **In the resources** the case of the names doesn't count. They are looked for in all MDD files, or in all `.res.zip` files when there are any, as by MDict readers.
- **Why by itself:** the file beside the MDX is lost today when the result goes to another folder.
- **A file that was found, not named,** never stops a conversion. If it can't be read, the report says so and the dictionary has no trees. Later places aren't tried, because the apps don't either.
- **Files in the resources stay there,** so older apps go on showing them.

### `merge`

A merge gives entries new ids, so the trees have to follow. They follow the **entries**, not the words:

- An entry that is still there keeps its nodes, also after its text was replaced.
- When a source text patch replaced all entries of a headword, a node leads to the one in the same place, or else to the first.
- When the entry is gone, the node becomes a heading and is reported.

Patches can't change a tree. To do that, `export`, edit the file and `build`, or use a project.

## In a project

A project needs the same file to come in and go out, but shouldn't keep its trees in it. **The trees are rows in `project.db`,** like redirects:

```sql
CREATE TABLE toc_node (
  id         INTEGER PRIMARY KEY,
  uid        BLOB NOT NULL UNIQUE CHECK (length(uid) = 16),
  parent     BLOB REFERENCES toc_node (uid),  -- NULL: a tree
  ord        INTEGER NOT NULL,                -- its place among its siblings
  title      TEXT,                            -- NULL: the headword
  target     TEXT,                            -- a word that nothing has yet
  target_index INTEGER,                       -- its "index"
  target_uid BLOB REFERENCES entry (uid),     -- or the entry
  anchor     TEXT,
  slug       TEXT,
  expanded   INTEGER NOT NULL DEFAULT 0,
  CHECK (target IS NULL OR target_uid IS NULL)
) STRICT;
```

[docs/project-format.md](project-format.md#contents-trees) has the table as it is, and what happens to a node when its entry is changed or deleted.

| | Rows in the database | A file `toc.json` in the folder |
|---|---|---|
| Renaming a headword | Nothing to do | The file must be changed together with the database, and repaired after a crash, as for [moved markup](project-format.md#moving-markup) |
| Undo | With everything else, as a third `kind` of `change_item` | Not covered |
| Moving one node among 100,000 | A few rows | The whole file |
| Editing by hand, Git | Only through export and import | Directly |

- `project import` takes the trees that `convert` or `build` would take, so that a project still builds to the same file as they do.
- `project toc <x.odixproj> --set <file>` and `--get <file>` replace and write them all. `--remove` takes them away. Single nodes are changed in ODIX Studio, on the tab **Contents**.
- `project update` leaves them alone. It only mentions that a newer source has trees when the project has none.
- A `target` that nothing has is kept, and `project check` lists it: nothing the author wrote is dropped. `check` also lists `toc://` links whose slug doesn't exist.

## Changes to the specification

Made with step 1, before the first file with `TOCS` was written:

1. **Flags, bit 0:** "expanded at the start" instead of "collapsed by default". Zero means what both apps do.
2. **The root node is the tree.** It has depth 0, no target and no anchor. Its title is the name in the tree table, and both point to the same string. The specification didn't say how the two names differ. Readers show the root's children, not the root.
3. **Reproducible:** nodes are in depth-first order already. The string pool holds each string once, in the order of first use.
4. **Building:** a link to this format, and that a converter may take over existing contents files.

## For applications

The library reads trees a node at a time, so a tree of any size opens at once. Nodes are numbers of this one file. Like entry ids, they change with every rebuild and must not be stored.

| C ([odix.h](../crates/odix-ffi/include/odix.h)) | JNI | |
|---|---|---|
| `odix_toc_trees(d)` | `tocTrees` | The trees as rows of root node and name; "" when the file has none |
| `odix_toc_children(d, node)` | `tocChildren` | The nodes directly below a node, as rows of node, entry id, title, anchor and flags |
| `odix_toc_path(d, node)` | `tocPath` | The way to a node in the same rows: the root first, the node last |
| `odix_toc_nodes_of_entry(d, id, …)` | `tocNodesOfEntry` | The nodes that open an entry |
| `odix_toc_node_of_slug(d, link, …)` | `tocNodeOfSlug` | The node of a link `toc://slug` |

The entry id is empty for a heading. The flags are 1 when there are nodes below it and 2 when it is open at the start. The converter in the library takes over contents files as `odix-cli convert` does, and its report has the same `toc` part.

What both DictTango apps do, in Reading Mode:

- **Which contents count:** the user's own contents entry (Android), then a file beside the dictionary, which the user put there, then `TOCS`, then a file in the resources.
- **One tree** shows its first level, without the tree's name. **Of several,** each is a row with its name, or "Table of contents" in the app's language when it has none.
- **Opening a node** uses its entry id and anchor. Nothing is looked up.
- **The entry being read** is marked in the tree, and the way to it opened, also after a link or Back: the node it was opened from, else the one already marked, else its first one.
- **A link `toc://slug`** opens the node's entry. One to a heading shows the heading in Reading Mode's tree, open. Outside Reading Mode, Android's links open the headword of the entry, as its other links do, so all entries with that headword are shown.

Two places in the Android app don't follow `toc://` links yet: the PC Console and the entry cards of AI Chat.

## Left for later

- **Pages,** entries without a headword for front matter. The format has them but no tool writes them yet. Until then such texts are ordinary entries with a headword, as in MDict dictionaries. A node will need a new field for them, because `entry` is a word.
- **An A–Z tree made by the converter.** It would be out of date after a merge that adds words, and both apps have a word list beside the tree.
- **Changing trees with a patch.**

## Steps

1. **Done:** the section in `odix-core` and `odix-build`, and `build`, `export`, `merge`, `info` and `verify` together, because every tool that rebuilds a file would otherwise drop the trees.
2. **Done:** `convert` with the files of the apps, and projects at the same time, because a project must build what `convert` makes.
3. **Done:** the library calls, contents files in the library's converter, and both apps.
4. **Done:** a tree editor in ODIX Studio, which also shows what an import and `check` say about trees.

## Decided

1. **Trees of a project** are in the database, not in a file.
2. **`convert` takes existing contents files by itself,** with `--no-toc`. It changes what `convert` makes of a dictionary that has one.
