# Dictionary projects with entries in JSON

These examples make [dictionary projects](../../../README.md#dictionary-projects) whose entries are
[JSON](../../../README.md#entries-in-json). An entry holds fields that you choose, and **views**
make HTML of them when the entry is shown. To change how all entries look, you change a view; the
entries stay as they are.

ODIX Studio opens the projects made here, and imports `source/verbs.txt` just as well.

## Running them

Build `odix-cli` first. From the workspace root:

```bash
cargo build --release -p odix-cli
```

Each example has a `build.sh` (Linux, macOS, Git Bash) and a `build.bat` (Windows) that write
into its `out/` folder. They run `ODIX_CLI` if it is set, otherwise `odix-cli` on the `PATH`,
otherwise the workspace's `target/release` or `target/debug` build.

```bash
bash 01-first-project/build.sh
```

```bat
01-first-project\build.bat
```

## The examples

### 1. [`01-first-project`](01-first-project): from source text to a dictionary

An entry in `source/verbs.txt`:

```text
simmer
{
  "pos": "verb",
  "forms": ["simmered", "simmering"],
  "senses": [
    {
      "id": "simmer-1",
      "text": "to cook gently, <b>just below</b> boiling",
      "celsius": 95.0,
      "examples": ["Simmer the soup until it thickens."],
      "see": ["boil"]
    },
    …
  ]
}
</>
```

What stands beside it is used by the import too:

| File | What it is |
|---|---|
| `verbs.meta.json` | The dictionary's settings. `"content": "json"` says what the entries are, and `json` what some fields mean: which aren't searched (`no_search`), which hold HTML (`markup`), and which are headwords of this dictionary (`words`), so that the check can look for them |
| `verbs.views/entry.html` | The view of an entry |
| `verbs.views/sense.html` | The view of one sense, which `entry.html` includes |
| `verbs.views/schema.json` | A JSON Schema. Only the check and editors use it |
| `verbs.templates/page_head.html` | A [template](../WithTemplates) with the link to the style sheet; templates work as for any other entries |
| `verbs.css`, `knife.svg` | Media, which the import packs. They have to be right beside the source, not in a folder |

```bash
odix-cli project import source/verbs.txt out/verbs
odix-cli project check out/verbs/verbs.odixproj
odix-cli project build out/verbs/verbs.odixproj --profile release
```

In the page that the script saves as `out/chop.html`, `{{ example }}` has escaped the `&` of the
example, and `{{ sense.text|markup }}` has left the tags of the sense as they are. In `simmer`,
`95.0` stays `95.0`.

**Try it:**

- **Change a view.** Edit `out/verbs/views/sense.html` and build again. The result is in
  `build/release/2`. Every entry still has the same `base_hash`, which `odix-cli lookup` shows.
- **Break an entry.** Take a comma out of `source/verbs.txt` and run the script again. The import
  takes the entry, the check names it with the line, and the script stops there. A build would
  refuse it too.
- **Break a rule of the schema.** Write `"pos": "vreb"`. The check lists the entry, but it could
  be built.

### 2. [`02-update`](02-update): a reader's edits and a newer source

The project of the first example gets changes from two sides:

- **`edits.jsonl`** is a [patch](../../../README.md#patches-for-odix-cli-merge), the format in
  which DictTango exports a reader's edits. It adds an example to `simmer`. The entry is given as a
  string, so that no program on the way changes a number or the order of the fields, and
  `base_hash` says which text was edited.
- **`newer/verbs.txt`** is a newer version of the source. `boil` has another example, `steam` is
  new, and `simmer` is changed as well.

```bash
odix-cli project update out/verbs/verbs.odixproj edits.jsonl
odix-cli project update out/verbs/verbs.odixproj newer/verbs.txt --newer --dry-run
odix-cli project update out/verbs/verbs.odixproj newer/verbs.txt --newer
```

`simmer` was changed on both sides, so yours is kept and the word is listed as a conflict.
`--conflicts take` would take the source's, and `--conflicts beside` would add it as a second
entry. Entries are compared without their white space: another layout is no difference.

## More

- [Entries in JSON](../../../docs/spec.md#json) in the specification has all the rules for
  entries and views.
- [The project format](../../../docs/project-format.md) describes what is in a project.
