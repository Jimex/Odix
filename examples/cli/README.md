# odix-cli examples

Scripts that build small ODIX dictionaries with `odix-cli`, each with a `build.sh` (Linux, macOS,
Git Bash) and a `build.bat` (Windows):

- [`Basic`](Basic): building from MDict source text, lookups, key rules, resources, plain
  text and Markdown entries, `merge` and `export`.
- [`WithTemplates`](WithTemplates): page and entry templates, given with `build --templates`
  or found in the entries.
- [`JsonProjects`](JsonProjects): dictionary projects whose entries are JSON, shown by views:
  import, check, build, and updating with a reader's edits and a newer source.
- [`ContentsTrees`](ContentsTrees): trees for browsing, from a `.toc.json` file: build, export,
  `merge`, and trees in a project.

`odix-cli.sh` and `odix-cli.bat` find the `odix-cli` to run: `ODIX_CLI` if it is set, otherwise
`odix-cli` on the `PATH`, otherwise this workspace's `target/release` or `target/debug` build.
To build it, run this from the workspace root:

```bash
cargo build --release -p odix-cli
```
