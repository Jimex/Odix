# Contents trees

These examples give a dictionary [contents trees](../../../README.md#contents-trees), with which
readers can browse it: chapters, topics or an appendix. The DictTango apps show them in Reading
Mode. An author writes the trees in a JSON file, `<name>.toc.json`, whose nodes name entries by
their words.

ODIX Studio imports `01-contents-file/garden.txt` with its trees, and edits them on the tab
**Contents**.

## Running them

Build `odix-cli` first. From the workspace root:

```bash
cargo build --release -p odix-cli
```

Each example has a `build.sh` (Linux, macOS, Git Bash) and a `build.bat` (Windows) that write
into its `out/` folder. They run `ODIX_CLI` if it is set, otherwise `odix-cli` on the `PATH`,
otherwise the workspace's `target/release` or `target/debug` build.

```bash
bash 01-contents-file/build.sh
```

```bat
01-contents-file\build.bat
```

## The examples

### 1. [`01-contents-file`](01-contents-file): trees from a file

`garden.toc.json` stands beside `garden.txt`, so `build` finds it by its name. It has two trees,
"Contents" and "Through the year". A part of the first:

```json
{"title": "Plants", "slug": "plants", "expanded": true, "children": [
  {"entry": "bean", "children": [
    {"title": "Sowing beans", "entry": "bean", "anchor": "sow"},
    {"title": "Picking beans", "entry": "bean harvest"}
  ]}
]}
```

| In the file | What it does |
|---|---|
| A node without `entry`, such as "Plants" | A heading, which only holds other nodes |
| A node without `title`, such as `bean` | Shows the headword of its entry |
| `"anchor": "sow"` | Opens the entry at the element with this `id` |
| `"entry": "bean harvest"` | A redirect, `@@@LINK=bean#pick`: the node leads to the same place |
| `"entry": "bed", "index": 1` | The second of the two entries for `bed` |
| `"slug": "herbs"` | A name for links: `<a href="toc://herbs">` in an entry leads to this node |
| `"expanded": true` | Readers show the node open at first |

The same entry may be in any number of places.

The script then shows:

- **`info`:** the trees, with the number of their nodes.
- **`export` and `build`:** the trees are written as `out/export/garden.toc.json`, and building
  that text gives the same trees.
- **`--toc mistakes.toc.json`:** a file with four mistakes. The report names each node by its
  place in the tree, and the dictionary is built all the same: a word that nothing has makes a
  heading, an `index` that is too high the first entry, and an unknown field is left out.
- **`--toc garden.ncx`:** the contents of an EPUB 2 book, which `build` and `convert` read too.

`convert` looks for such files beside an MDX and in its resources by itself. `--no-toc` makes a
dictionary without trees.

### 2. [`02-merge`](02-merge): what a merge does to them

Nodes follow their entries. `patch.txt` changes the dictionary of the first example:

- **tomato** is replaced: its nodes lead to the new text.
- **mint** is deleted: its node becomes a heading, and the report says so.
- **pumpkin** is added. A patch can't change the trees, so no node leads to it. To add one, edit
  the exported `garden.toc.json` and build again, or use a project.

### 3. [`03-project`](03-project): trees in a project

An import takes the trees into the [project](../../../README.md#dictionary-projects), where a node
stays with its entry, also when that is renamed.

| Command | |
|---|---|
| `project toc x.odixproj` | Shows the trees |
| `project toc x.odixproj --get file` | Writes them to a file |
| `project toc x.odixproj --set file` | Puts those of a file in their place |
| `project toc x.odixproj --remove` | Removes them |
| `project check x.odixproj` | Lists nodes and `toc://` links that lead nowhere |

`seasons.toc.json` has a node for `pumpkin`, which has no entry here, and no nodes called `plants`
and `herbs`, which links in the entries name. So the check finds three problems. The script then
puts the first trees back, and builds.

**Try it:** open `out/garden/garden.odixproj` in ODIX Studio and move nodes about by dragging.

## More

- [The input format](../../../docs/toc-input.md) has all fields, and what happens when something
  is wrong.
- [The specification](../../../docs/spec.md#table-of-contents) says how the trees are stored.
