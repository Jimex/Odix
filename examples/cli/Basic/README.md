# odix-cli basics

Small examples of the everyday `odix-cli` commands: building a dictionary from MDict source
text, looking words up, key rules, resources, plain text and Markdown entries, editing with
`merge`, and `export`. For page and entry templates, see [`../WithTemplates`](../WithTemplates).
The full command reference is in the [README](../../../README.md#the-odix-cli-command).

## Running them

Build `odix-cli` first. From the workspace root:

```bash
cargo build --release -p odix-tools
```

Each example has a `build.sh` (Linux, macOS, Git Bash) and a `build.bat` (Windows) that write
into its `out/` folder. They run `ODIX_CLI` if it is set, otherwise `odix-cli` on the `PATH`,
otherwise the workspace's `target/release` or `target/debug` build.

```bash
bash 01-first-dictionary/build.sh
```

```bat
01-first-dictionary\build.bat
```

## Source text

`build` reads the format MdxBuilder reads:
- **An entry:** a headword line, then the entry's text, then a line holding only `</>`.
- **A redirect:** an entry whose text is `@@@LINK=word`. It becomes another key for the entries
  of `word`.
- **Several entries:** a headword can have more than one.

Files are UTF-8, with or without a BOM, or UTF-16 with a BOM.

```text
cat
<b>cat</b> <i>noun</i><br>A small furry animal with whiskers, often kept as a pet.
</>
kitten
@@@LINK=cat
</>
```

## The examples

### 1. [`01-first-dictionary`](01-first-dictionary): build, look up, check

`animals.txt` has five entries, two of them for `bat`, and two redirects. The script runs:

| Command | Shows |
|---|---|
| `build animals.txt -o out/animals.odix --title "Animals" --languages en` | The build report, ending with a check of every entry and key against the source |
| `info out/animals.odix` | Title, languages, key rules, sections |
| `lookup out/animals.odix bat` | Both `bat` entries as text, each under a line with its id and `base_hash` |
| `lookup out/animals.odix ca --prefix 10` | The word list from `ca`, as the app lists it |
| `lookup out/animals.odix kitten` | The cat entry, found through the redirect |
| `lookup out/animals.odix kitten --page` | The page a reader shows for it |
| `lookup out/animals.odix hors` | Not found, with the nearest words suggested |
| `verify out/animals.odix` | Section checksums, every entry decoded, every key found |

`lookup` prints each entry as text: tags removed, with paragraphs, line breaks and list items
kept. `--brief` lists the entries without their text and `--json` gives the same as JSON.
`--html` prints an entry's HTML as stored. `build` moves the markup every entry starts or ends
with into the file's templates (here the leading `<b>`), so `--html` output can begin mid-tag.
The text output and `--page` include it.

### 2. [`02-key-rules`](02-key-rules): how typed words find headwords

| Build | `rome` | `NEW YORK` | `email` | `Sao Paulo` |
|---|---|---|---|---|
| Default: case folded; accents, spaces and punctuation kept | Rome | New York | not found | not found |
| `--strip-chars "-"` | Rome | New York | e-mail | not found |
| `--casefold none` | not found | not found | not found | not found |

`São Paulo` (with the accent) finds its entry in every build. `--strip-chars` lists exactly the
characters keys ignore; there is no option to drop accents.

### 3. [`03-resources`](03-resources): pictures, sounds and CSS

`--resources res` packs the `res` folder into `out/shapes.res.zip`, whose comment names the
`.odix` file's UUID.
- **Links:** relative links and `sound://` links become `res://` links, which readers serve from
  the ZIP. For example, `img/circle.svg` becomes `res://img/circle.svg`.
- **Style sheets:** the `<link>` every entry starts with moves into the page head.
- **`res` commands:** `res list`, `res verify --for`, `res pack` and `res extract` work on the
  ZIP. `--resources` also takes ZIPs, MDD files and MDX files.

### 4. [`04-text-and-markdown`](04-text-and-markdown): entries that aren't HTML

`--format text` stores plain text. Readers keep its line breaks and escape `<` and `&`.
`--format markdown` stores Markdown, rendered as CommonMark, where `[current](entry://current)`
links to another headword. `lookup --html` shows the HTML a reader makes of each, and `lookup`
the text.

### 5. [`05-merge`](05-merge): changing a dictionary

`merge` applies patches in order and rebuilds the file. It keeps the file's UUID, settings and
resource ZIP, and keeps the old file as `fruit.odix.bak` (`--no-backup` to skip that).

`patch.txt` is MDict source text:
- **cherry:** replaced, because the patch has entries for it.
- **mango:** added, because the dictionary doesn't have it.
- **plum:** deleted with `@@@DELETE`. Its redirect `damson` goes with it.

`patch.jsonl` holds one change per line:
- **apple:** replaced, with a `base_hash` check.
- **bank:** the second entry deleted (`index` 1).
- **lemon:** a note added after it.
- **lime:** added.
- **apples:** a new redirect to apple.

`--dry-run` reports what would change. Running `patch.jsonl` a second time shows two protections:
- **Conflict:** apple's `base_hash` no longer matches, so that change is skipped. `--force`
  applies it anyway, and `--strict` writes nothing.
- **Not found:** the second `bank` entry is already gone.

`patch.jsonl` holds the `base_hash` that `lookup` prints for apple in `fruit.txt`. If you change
that entry, copy the new value in.

### 6. [`06-export-and-rebuild`](06-export-and-rebuild): settings and export

`build` takes the dictionary's settings: `--title`, `--description-file`, `--languages`,
`--author`, `--licence`, and the key rules.

`export` writes the dictionary back out:
- **`verbs.txt`:** the entries as source text.
- **`verbs.meta.json`:** the settings.

`build` finds `<name>.meta.json` beside the source, so the exported text builds the same
dictionary with no options. `--like x.odix` takes the settings from an existing file instead.
