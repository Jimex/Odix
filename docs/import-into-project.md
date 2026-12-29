# Importing into an existing project

**The plan for this phase.** Steps 1 and 2 of the [steps](#steps) are built: everything but Studio's part. Their rules are in [project-format.md](project-format.md#importing-into-a-project), which counts where the two differ. When the last step is built, this page goes.

This phase brings entries and redirects from a file into a project that already has some, for three purposes:

| Purpose | Example |
|---|---|
| **A newer version** of the source the project came from | The publisher's MDX of this year, while the author's own corrections stay |
| **Entries of another dictionary** | A chosen part of a second dictionary, which then belongs to this project |
| **Edits** made in DictTango | Corrections made while reading on the phone |

The `.odix` format, the readers and the apps don't change.

## Principles

1. **Compare first, write later.** An import first makes a comparison. Nothing in the project changes until the author imports.
2. **The author's work is never overwritten or deleted by default.** Whatever would do that is listed, and waits for a choice.
3. **One import is one undo step.** It happens completely or not at all.
4. **The result belongs to the project.** There is no link to the source, only a record of where entries came from.

## Sources

| Source | Notes |
|---|---|
| MDX file | As for a new project |
| MDict source text, one or more files | As for a new project. DictTango's "MDX source" export of edits is such a text. |
| `.odix` file | New as a source. Page entries are counted and left out. |
| `.jsonl` patch | The format of `odix-cli merge`, which DictTango on Android exports as "ODIX patch" |

- **DictTango's `.json` export isn't read.** Its hashes are of the text as the app shows it, so they can't be compared with a project's. The message names the patch export instead.
- **DictTango on Windows has no export of edits yet;** it can only merge them into the `.odix` file. Until it has one, its edits reach a project through that file, with the limits described under [What isn't known](#what-isnt-known).
- **Settings, templates and author's data (`USER`) of the source aren't taken.** The project's own stay.

The author says what the source is: **a newer version** of one of the project's earlier imports, or **another dictionary**. Only a patch and an `.odix` file with the project's own UUID need no answer. An `.odix` file that was converted from the project's MDX counts as a newer version of it. The editor suggests the first when the title or file name is that of an earlier import. When a file has the SHA-256 of one imported before, it says so.

## The comparison

For each entry there are up to three texts, of which only hashes are needed to compare:

- **base:** the text as it was last imported (`entry_origin`)
- **mine:** the text in the project now
- **theirs:** the text in the source

### Finding the pairs

Records and entries are paired by headword, where an entry counts under the headword it had when it was imported. So an entry the author has renamed is still found, and one that was deleted too. Within a headword:

1. Pairs with the same text: theirs is base, or theirs is mine.
2. If as many records as entries are left, they are paired in order.
3. If not, they are paired in order as far as it goes, but marked **unsure**. An unsure pair is always a conflict.

Step 3 matters for texts that hold only a part of a headword's entries, as DictTango's text export does.

An entry that has no origin in the import being followed, such as one the author wrote, is only compared by its present headword.

### The groups

| Group | How it is recognised | Preselected |
|---|---|---|
| Same | theirs = mine | Nothing to do |
| Changed in the source | mine = base, theirs differs | **Take theirs** |
| Changed here | theirs = base, mine differs | Keep mine |
| **Conflict** | Both differ from base, base isn't known, or the pair is unsure | Keep mine |
| New | No entry has this headword | **Add**, unless only a part was taken before (below) |
| Headword exists | A new record beside entries it isn't paired with | Another dictionary: **add beside them**. Newer version: leave out. |
| Deleted here | The author deleted the entry | Stays deleted |
| Gone from the source | An earlier import had it, this one doesn't | Keep mine |

The other choices are: take theirs, keep mine, or add theirs beside mine; for a new record, add it or leave it out; for a deleted entry, leave it deleted or bring it back with the source's text; for one that is gone, keep or delete it.

- **Taking theirs replaces the text only.** Headword, order and `uid` stay the author's, and redirects to the entry stay valid. Entries that are added go last under their headword.
- **"Gone" is never preselected for deletion,** because a source may be only a part. When most entries are gone, the comparison says that the source looks like a part.
- **A renamed headword in the source** shows as one gone and one new entry. Recognising it isn't part of this phase.
- **After a part of a dictionary was taken,** its next version can't tell new entries from those left out before. The import therefore notes that it took only a part, and "new" is then not preselected.
- Imported entries can be marked "needs review". This is off unless chosen.

### Redirects

Redirects have no origin, so they are compared as pairs of key and target:

| Case | Preselected |
|---|---|
| The project has it | Nothing to do |
| The author deleted it | Stays deleted |
| The key leads elsewhere here, to a target the source doesn't have | Conflict: keep mine |
| Otherwise | Add |

Redirects the source doesn't have are kept and counted. The comparison can't tell whether they are the author's.

### What isn't known

A comparison without a base can say that two texts differ, but not who changed them. All these differences are conflicts:

- **An `.odix` file built from this project,** with edits merged into it. A project doesn't keep the texts of its earlier builds, and using the current build as the base would be wrong: if the file comes from an older build, the author's newer changes would look like old text and be overwritten.
- **An origin whose hash was made under other body rules,** for example before the content type was changed. This settles open question 5 of the project format.
- **A patch without `base_hash`,** which DictTango writes for edits of an MDX.

The author can still settle a whole group with one choice.

### Patches

Changes are applied in the file's order to a list of the project's entries, as `odix-cli merge` does. The result is then compared, so notes and several changes of one entry come out as one new text.

- `base_hash` is the base. An entry is first looked for by it among the entries of its headword, and only then by `index`. So an edit still finds its entry after the author has changed the order.
- **When `base_hash` fits, the change is preselected, a deletion too:** someone asked for it, and the entry hasn't changed since.
- `redirect` and `unlink` go into the list of redirects.
- A patch that was imported before shows as "same".
- A text that starts and ends with the shared header and footer, as edits of an MDX do, loses them first.
- Patches hold HTML, so a project in Markdown or plain text refuses them.

## Making texts comparable

### Shared markup

The first import cuts out the header and footer that *all* entries share, and moves their leading style and script tags to the page head. Doing the same with a newer source isn't enough: **one unusual new entry changes what all entries share. The cut then falls elsewhere, and every entry looks changed.**

So the cut must be the same as before. There are up to four candidates:

1. the header and footer noted at the import being followed (noted from now on)
2. those in the project's `templates/`
3. those found in the new source
4. none

**The one that makes the most texts equal to their base is used.** This also works for projects imported before the header and footer were noted, and when the author has changed the templates since.

- An entry that lacks the header or footer keeps its whole text and is a conflict: the build will put the project's header around it.
- Leading style and script tags are cut when the page head loads the same file, or the followed import cut them. Others stay in the entry.

**Another dictionary** has its own markup, and its entries may look wrong without it. Its header and footer therefore go back into the entries, unless the author chooses to leave them out. Styles and scripts of its page head aren't added to the project, because they would change all its entries; the comparison lists them. A `.odix` file with the project's own UUID isn't another dictionary: its entries are taken without header and footer.

### Content types

| Source | Project | |
|---|---|---|
| Same type | | As it is |
| Compact HTML | HTML | Markers are expanded |
| Compact HTML with other styles | Compact HTML | Markers are expanded with the source's styles |
| HTML | Compact HTML | As it is |
| HTML of any kind | Markdown or text, or the reverse | Refused |

When a newer version has other styles, nearly every entry looks changed. The comparison says so; changing the project's styles first and comparing again avoids it.

HTML that goes into a compact project may contain something that reads as a marker, such as `` `1` ``. Such an entry is a conflict, with that reason.

## Media

Media are a separate choice, on by default. They come from beside the source, as for a new project, and go into a new ZIP in `packages/`. It holds only what the project doesn't have or has with other bytes.

| | Place in the list | Same name, other bytes |
|---|---|---|
| Newer version | Before the package of the import it follows | The new file wins. Loose files and sources before that package still win over both. |
| Another dictionary | Last | **The project's file wins,** and the names are listed |

A second dictionary's `style.css` must never replace the project's. The entries that need it won't look right until the author has renamed the file and its links, and the comparison says so.

Old packages stay, because entries that were kept may need them. A patch has no media.

## Writing

1. The new ZIP is made under a temporary name.
2. A [snapshot](project-format.md#snapshots) is made.
3. All changes to the database are made in one transaction, as one undo step named "Import *file*". Each entry is checked once more: if one isn't what the comparison showed, nothing is written, and the comparison is made again with the choices that still apply.
4. The ZIP gets its name and is added to the manifest.

Cancelling up to the end of step 3 leaves the project as it was. After a crash between 3 and 4 the entries are there without their media; the check reports those, and importing the file once more brings them.

**Undo takes back entries, redirects and origins, but not media,** like everywhere in a project. The new package stays in the list and can be removed there. For a newer version the message after undoing says so, because the package's files win over the older ones.

### Being asked only once

A choice should hold for the next version of the source too:

- **Taken or kept,** the entry's origin becomes the new text. If the author kept their own, the same text isn't a conflict next time.
- **A record left out of a newer version** is stored as a deleted entry without text, with its origin. Next time it counts as "deleted here". For another dictionary this isn't done: it could be hundreds of thousands of rows for a few entries taken.
- **Gone and kept** isn't remembered. Such entries are listed again.

Origins are only written for headwords where something differs from the last version, so an update of a million entries of which few changed stays small.

### Size

- Comparing reads the source once and keeps its texts in a temporary file in `.work/`, about a quarter of their size. Hashes and choices are in memory, texts aren't.
- Before writing, the space for the snapshot, the ZIP and the database is compared with what is free. If it isn't enough, the import stops and names both numbers.
- Large steps are undone and redone with progress, and can be cancelled.

## Database format 2

```sql
ALTER TABLE import ADD COLUMN follows INTEGER REFERENCES import (id);      -- the import this is a newer version of
ALTER TABLE import ADD COLUMN set_id  INTEGER REFERENCES change_set (id);  -- its undo step; NULL: it made the project
ALTER TABLE import ADD COLUMN header  TEXT;                                -- what was cut from the entries
ALTER TABLE import ADD COLUMN footer  TEXT;
```

- **Base** is the entry's newest origin among the followed import and those before it in the chain, leaving out imports whose step is undone. When an undone step is dropped, its import and origins go too.
- **Undoing an added entry removes its row, and with it its origins.** They are kept in the change item, so that redo brings them back.
- **`META` `source`** comes from the newest import in the chain that made the project. Today it is the newest import of any kind, so a small patch would replace the note about where the dictionary came from.
- `kind` can also be `odix` or `patch`. That only a part was taken is noted in `options`.
- An older database is copied to `backups/` and changed when it is next opened for writing, as the format promises. This is the first time that happens. Reading and building an older one still works without the change, and so does going back to an older snapshot. **Older versions of Studio and `odix-cli` refuse the changed project.**

## In Studio

"Import into this project…" asks for the file and what it is, saves what is being typed, and makes the comparison with progress.

- **The comparison is a tab of the project:** the groups with their counts at the left, conflicts first; the entries of the chosen group in a list; and both texts side by side with their differences marked. For an entry of the source there is a preview as well.
- A choice applies to one entry, to the selected ones, or to all that the filter shows. The filter is that of the entry list. This is how a part of another dictionary is chosen.
- The button says what will happen: "Import: 120 changed, 45 new, 0 deleted".
- **Texts aren't mixed line by line.** To combine both, the author takes one and edits it, or puts both beside one another.
- The project can be edited meanwhile. Closing the project throws the comparison away.

## In `odix-cli`

```text
odix-cli project update <x.odixproj> <source…> (--newer[=import] | --other) [--dry-run] [--json]
    [--conflicts keep|take|beside] [--gone keep|delete] [--no-media] [--review]
```

`--dry-run` prints the counts and conflicts and writes nothing. Without the options, the preselected choices apply, and the remaining conflicts are listed. `--newer` follows the import that made the project, or the one with the number `project info` shows. A patch and the project's own `.odix` need neither. `project import` still makes new projects.

## Where the code goes

| Crate | New |
|---|---|
| `odix-tools` | Preparing a source with a given cut; reading an `.odix` as a source, with or without its header and footer; reading a patch as a list of changes |
| `odix-project` | The comparison, its choices, writing it, database format 2 |
| `odix-cli` | `project update` |
| `studio-core`, Studio | The comparison as a job, and its tab |

`convert`, `merge` and new projects give the same bytes as before.

## Tests

- Importing the same source again changes nothing, not even the revision; also after the author changed the templates, and with one new entry that lacks the shared header.
- Each group, with each choice, for one entry and for several with the same headword; also for entries that were renamed, deleted, or put in another order.
- With the preselected choices, no text the author changed is lost: random edits, then a random newer source.
- A second update asks nothing that was settled in the first.
- A project that nobody edited, updated to a newer source with everything taken and what is gone deleted, shows the same text for each headword as a new import of that source, when all its entries have the shared header and footer. Only the order of entries with the same headword may differ.
- After taking a part of another dictionary, its next version preselects no entry that was left out.
- Edits exported by DictTango give the same entries as `odix-cli merge` on the built file.
- Undo and redo restore the exact rows, origins too.
- Cancelling at every check leaves the project as it was.
- A project of format 1 is read, built, changed to format 2, and brought back from an old snapshot.
- 330,000 entries: time and memory of a comparison, an import and its undo are measured. The memory must not grow with the length of the texts.

## Steps

1. *Built.* **Newer versions and other dictionaries, from MDX and source text:** the comparison, database format 2, writing and undo, and `project update`.
2. *Built.* **`.odix` files, patches and media.** Measured with 330,000 made-up entries and 30,000 media files: comparing an `.odix` file took 7 s and 200 MB of memory, importing it with 6,500 changed entries and 3,000 changed files 13 s, and a patch with 20,000 changes 3 s.
3. **Studio:** the comparison tab.

## Not in this phase

- A new project from an `.odix` file. `odix-cli export` and `project import` do that today.
- Recognising headwords renamed in the source, and mixing two texts.
- Taking settings, templates or author's data from a source.
- Changes in the apps. An export of edits in DictTango on Windows would be worth adding there.

## Decided

1. **Conflicts keep the author's text unless they choose otherwise,** and don't stop an import. The alternative, to refuse an import while conflicts are open, is stricter but tiring with hundreds of them.
2. **Database format 2.** Without it, undoing an import would leave wrong origins, and the next comparison would hide changes. The price is that older programs refuse the project.
3. **An `.odix` file built from the project is compared without a base,** so every difference is a conflict. This is the safe way. Patches are the better way for DictTango's edits.
4. **Media on by default,** with the project's files winning over another dictionary's.
