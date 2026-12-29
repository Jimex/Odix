# Finding shared markup in a project

**A design that was agreed on.** Steps 1 and 2 are built; [project-format.md](project-format.md) describes them under [Moving markup](project-format.md#moving-markup) and [After a move](project-format.md#after-a-move). When step 3 is too, this page goes.

Studio looks through all entries for markup they share at their start and end, and moves what the author chooses into the templates. The `.odix` format, the readers and the apps don't change. The project's database gets a new format version.

An import does this once, by strict rules: one entry without the wrapper is enough to leave the wrapper in all of them. Afterwards nothing looks again.

## What the author sees

**Find shared parts…** in the Templates tab searches the project as it is saved and opens a tab, **Shared parts**, like the one for a comparison. It lists what was found, in the order it stands in the entries:

| Found | Moves to | Other places offered |
|---|---|---|
| CSS: `<link>`, `<style>` | Page head | |
| `<script src>` at the start | Page head | After all entries |
| `<script src>` at the end | After each entry | Page head, after all entries |
| Inline script, comment, or a whole element that is the same everywhere | Before or after each entry, where it stood | Inline script: page head, after all entries |
| A wrapper: an opening tag at the start and its closing tag at the end | Before and after each entry | |

- **Each row says how many entries have it.** It is chosen from the start only when all of them do.
- **Beside the list** are an entry's text now and then, the new templates, and the preview with them.
- **Move** does all that is chosen as one step. Texts and templates that aren't saved have to be saved first.
- **What goes to a page part is there once per page** instead of once per entry. For a script this can matter: one that sets up the entry it stands in may then do so for none, or only for one. The row says so.

### Entries that lack a part

The format puts the entry templates around *every* entry; one entry can't be left out. So an entry without the wrapper would get it. For each row the author can:

- open the entries that lack it, correct them, and search again, or
- tick **Also for the 3 entries without it**, after which the row can be chosen.

For CSS and scripts the same tick means that the pages of those entries load them too.

## "After all entries" isn't shown by the apps yet

Both DictTango apps fetch entries with `odix_entries_html`. It returns the page head and the entries in their headers and footers, but not the parts before and after all entries. **A script moved there works in Studio's preview and does nothing in DictTango.** The same is true today of whatever an author types into these two parts.

- Until the apps show them, nothing goes there unless the author picks it, and the row then carries this warning.
- Showing them is a task for the two app repositories, with `odix_page_part`, which exists. `odix_entries_html` itself must not change, because the apps store hashes of what it returns.

The page head does work in the apps. It stands just before the entries there, not in `<head>`.

## What counts as shared

- **Only the start and the end of entries.** What repeats in the middle has no template to go to.
- **HTML and compact HTML.** In compact HTML only the start is searched, up to the first marker, and wrappers stay. Markdown and text have no such markup.
- **Whole tags only, and pairs together.** A wrapper is moved only if in each entry the tag that closes it is the last one. So each entry stays complete HTML by itself, unlike after an import, which may cut `<p>` off at the start and leave `</p><p>` inside.
- **The outer before the inner:** a wrapper can only be moved with those around it. CSS and script references inside a wrapper can be moved without it.
- **The same reference** loads the same URL with the same attributes, however it is spelled. One the page head has already is only removed from the entries.
- **Listed** are CSS and scripts however few entries have them (the hundred most common), and the rest from half of the entries on.
- **White space** before and after a moved reference goes with it, as in an import, and so does white space at the very start and end of an entry. All other white space stays where it is.
- **Anything with `{{` stays,** because it would become a placeholder.
- New parts go to the end of the page head and to the inner side of the entry templates. What the author has there stays.

## Moving, and taking it back

Entries are in the database and templates are files, and nothing covers both. If only one of them changed, markup would be missing or there twice.

1. A snapshot is made.
2. One transaction changes the entries, as one step for undo, and notes the new templates in `info`.
3. The template files are written, and the note is deleted.

**While the note is there, it counts instead of the files,** for builds, checks and snapshots too. If the program stops after step 2, the next one that opens the project for writing does step 3. So a build has the state before or after, never a mixture.

**Undo and redo** put entries and templates back together, in the same way. If the author has changed one of these templates since, undo stops and says which. Studio then offers to go on without that change, after another snapshot.

## Later versions of the source, and patches

A plain bulk change would spoil updates. Tried with 200 made-up entries, of which 199 had the wrapper: afterwards all 199 counted as changed by the author, and the 3 that changed in the next version became conflicts. So each move is remembered:

```sql
CREATE TABLE markup_move (
  id         INTEGER PRIMARY KEY,
  set_id     INTEGER NOT NULL UNIQUE REFERENCES change_set (id) ON DELETE CASCADE,
  cut        TEXT NOT NULL,                   -- JSON: the parts that were moved, in order
  templates  TEXT NOT NULL,                   -- JSON: each changed template before and after
  body_rules TEXT NOT NULL                    -- the rules of the hashes in moved_entry
) STRICT;
CREATE TABLE moved_entry (
  entry_id INTEGER NOT NULL REFERENCES entry (id) ON DELETE CASCADE,
  move_id  INTEGER NOT NULL REFERENCES markup_move (id) ON DELETE CASCADE,
  before   BLOB NOT NULL CHECK (length(before) = 8),
  after    BLOB NOT NULL CHECK (length(after) = 8),
  PRIMARY KEY (entry_id, move_id)
) STRICT, WITHOUT ROWID;
```

**A newer version** is cut as today and then by every move made since, in order. Undo steps are numbered in order, so `set_id` says which moves came after an import.

- **The source didn't change an entry** if its text, cut only as at the import, has the hash in `entry_origin`.
- **The author didn't change it** if following `before` → `after` from that hash leads to the present text.
- An entry the author edited before the move has no such chain. It counts as changed by the author, which is right.
- An import notes its cut without the moves, because entries it doesn't touch keep their older origins. So the moves stay needed.
- Moves that are undone don't count. Undo removes the rows of `moved_entry` and redo writes them again, because an entry may have gone and come back in between, or the rules of the hashes may have changed.

**Patches from DictTango** name the text they were made on by its hash. After a move no text in the next build has its old hash, so an edit made on an older build would find nothing. With `before`, the comparison recognises it, and cuts the edit's text in the same way. In compact HTML this isn't possible, because the hash is of the expanded text; there such edits are conflicts.

This holds for importing a patch into the project. `odix-cli merge` knows only the `.odix` file, so old patches are conflicts there.

**The database becomes format 3.** An older one is changed when it is opened for writing, after a snapshot that is kept, as from 1 to 2.

## Cost

Measured with 200,000 made-up entries: 1.4 s to search, 6 s to move with the snapshot, 8 s to undo. The database grew from 82 to 177 MB, mostly because undo keeps the old texts.

## Steps

1. **Built. `odix-project`:** finding, cutting, moving, undo with the templates, format 3. Tests: when only wrappers are moved, every page has the same HTML as before, except for white space at the ends of entries; stopping at every point leaves the state before or after; build, snapshot and undo in between.
2. **Built. `odix-project`:** updates and patches after a move, with the random edits of `tests/update.rs`. No release between 1 and 2, because until then updates give false conflicts.
3. **Studio:** the button, the tab, undo's question. The window test gets a part for it.

## Decided

1. **"After all entries"** is offered with the warning, before the apps show it.
2. **Entries without the wrapper** are corrected, or get it. A mark in the `.odix` format for entries without templates would need new versions of both apps.

## Left out

- Markup that differs from entry to entry, such as `id="cat"`, even where a placeholder could stand for it.
- Moving markup back from the templates into the entries, other than by undo.
- Changing scripts so that they work when they run once per page.
- A command in `odix-cli`.
- Doing it by itself, on import or on a build.
