// The JNI functions in libodix_ffi.so are named for this class and package, so a copy of it
// (or the original) must live at cn.jimex.dict.engine.odix.OdixNative. This is the same file the
// DictTango app uses; see crates/odix-ffi.
package cn.jimex.dict.engine.odix

/**
 * The ODIX reader in `libodix_ffi.so` (Rust, the `odix-ffi` crate; for this sample, built with
 * `examples/android/build-ffi.sh`). A dictionary is a `long` handle from [open], freed by [close].
 * [open] reads ODIX files only and refuses anything else; [metaJson]'s `format` gives the
 * format version ("ODIX 1.0").
 *
 * Calls that return many rows give one string: fields separated by [FIELD], rows ended by [ROW].
 * Errors come back as a RuntimeException whose message starts with "ODIX".
 */
object OdixNative {
    const val FIELD = '\u001f'
    const val ROW = '\u001e'

    /** False when the library could not be loaded (for example an ABI it was not built for). */
    val isAvailable: Boolean = try {
        System.loadLibrary("odix_ffi")
        true
    } catch (e: Throwable) {
        false
    }

    @JvmStatic external fun open(path: String): Long
    @JvmStatic external fun close(handle: Long)
    @JvmStatic external fun entryCount(handle: Long): Int
    @JvmStatic external fun metaJson(handle: Long): String

    /** Entry ids whose key equals the normalized query; entries whose headword is the query as typed first. */
    @JvmStatic external fun lookup(handle: Long, query: String): IntArray

    /** Rows of (display headword, entry id) for keys starting with the query (or equal to it when [exact]). [limit] counts keys. */
    @JvmStatic external fun matchKeyword(handle: Long, query: String, limit: Int, exact: Boolean): String

    /** Rows of (index in [handles], display headword, entry id): [matchKeyword] over several dictionaries in one call. */
    @JvmStatic external fun groupMatchKeyword(handles: LongArray, query: String, limit: Int, exact: Boolean): String

    /**
     * The place in entry [id] that [query] leads to, for a redirect such as `@@@LINK=word#anchor`: the id of an
     * element there, to scroll to once the page has loaded. Empty when the entry opens at its start. [query] is what
     * was looked up, or the display headword of the row chosen.
     */
    @JvmStatic external fun anchor(handle: Long, query: String, id: Int): String

    @JvmStatic external fun headword(handle: Long, id: Int): String

    /** The contents trees as rows of (root node, name); "" when the file has none. The name may be "". */
    @JvmStatic external fun tocTrees(handle: Long): String

    /**
     * The nodes directly below [node] as rows of (node, entry id, title, anchor, flags). The entry id is "" for a
     * heading. The anchor is the id of an element in the entry, or "". Flags: 1 when there are nodes below it, 2
     * when it is open at the start. Nodes are numbers of this file and must not be stored.
     */
    @JvmStatic external fun tocChildren(handle: Long, node: Int): String

    /** The way to [node] in the same rows: the root of its tree first, the node itself last. */
    @JvmStatic external fun tocPath(handle: Long, node: Int): String

    /** The nodes that open entry [id], in the order of the trees. */
    @JvmStatic external fun tocNodesOfEntry(handle: Long, id: Int): IntArray

    /** The node of a link `toc://slug` ([link] is all of it or only the slug), or -1 when there is none. */
    @JvmStatic external fun tocNodeOfSlug(handle: Long, link: String): Int

    /** The entries' HTML: the dictionary's shared page head, then each entry with its header and footer. */
    @JvmStatic external fun entriesHtml(handle: Long, ids: IntArray): String

    /** Queues a background read of the sections a lookup touches, so the first keystroke does not wait for storage. */
    @JvmStatic external fun prefetch(handle: Long)

    /** [query] folded by the dictionary's key normalization, as its keys are. */
    @JvmStatic external fun normalize(handle: Long, query: String): String

    /** One entry's body as HTML, without the page head, header or footer. */
    @JvmStatic external fun entryHtml(handle: Long, id: Int): String

    /** Full-text search through the file's own index: entry ids, best first. Empty when the file has none (`meta.fts` is null). */
    @JvmStatic external fun search(handle: Long, query: String, limit: Int): IntArray

    /**
     * Entry ids in `from until from + count` matching [pattern] (Rust regex syntax, dot matches
     * newlines) in the headword ([inWord]) or the content ([inContent]; its text when [stripHtml]).
     * Call it chunk by chunk to show progress and stop early.
     */
    @JvmStatic external fun scan(handle: Long, from: Int, count: Int, pattern: String, ignoreCase: Boolean, inWord: Boolean, inContent: Boolean, stripHtml: Boolean): IntArray

    /** Sorted entry ids reached through a variant or redirect key matching [pattern] (as in [scan]); headwords are not included. */
    @JvmStatic external fun scanVariants(handle: Long, pattern: String, ignoreCase: Boolean): IntArray

    /** Null if [pattern] is a valid Rust regex, else the compiler's message. */
    @JvmStatic external fun checkPattern(pattern: String): String?

    /** Headwords of entries `from until from + count`, each ended by [ROW]. */
    @JvmStatic external fun headwords(handle: Long, from: Int, count: Int): String

    /**
     * Converts an MDX file to `<outDir>/<mdx name>.odix` and returns a JSON report (`odix_path`,
     * `zip_path`, `entries`, `key_count`, `empty_key_fallbacks`, `seconds`, ...). Keys ignore exactly
     * the characters in [stripChars] (none when empty; the MDX's StripKey is not used) and keep
     * accents. [caseMode]: -1 follows the MDX's KeyCaseSensitive, 0 folds case, 1 keeps it. These are
     * the rules `odix-cli convert` applies, through the same code. [fts] adds a full-text index;
     * [resources] packs the MDD files and the loose files next to the MDX into `<outDir>/<mdx name>.res.zip`.
     */
    @JvmStatic external fun convert(mdxPath: String, outDir: String, stripChars: String, caseMode: Int, level: Int, fts: Boolean, resources: Boolean): String

    /**
     * Applies JSON Lines or MDict source text patches ([patches]: one path per line) to [odixPath] and
     * rebuilds it in place, keeping the old file as `<name>.odix.bak` when [backup] is set. The UUID,
     * settings, `created` date and resource ZIPs stay; META gets a `modified` date. [resourcesAdd] (one
     * path per line, may be empty) adds files to the resource ZIP. With [strict] nothing is written when
     * a change is not found or conflicts; [force] applies changes whose `base_hash` no longer matches.
     * Returns a JSON report (`replaced`, `added`, `deleted`, `noted`, `not_found`, `conflicts`, `entries_after`,
     * `warnings`, ...). Close every handle of the file afterwards and open it again.
     */
    @JvmStatic external fun merge(odixPath: String, patches: String, resourcesAdd: String, level: Int, backup: Boolean, force: Boolean, strict: Boolean): String

    /**
     * The `base_hash` of an entry: XXH3-64 of [entryHtml], or of [entrySource] when the entries are JSON
     * (`meta.content` is `json`), as 16 lowercase hex digits.
     */
    @JvmStatic external fun entryHash(handle: Long, id: Int): String

    /**
     * Which entry this is, to find it again in a later build with [findEntry]: one row of (headword,
     * `base_hash`, occurrence, hint). Entry ids change with every rebuild and must not be stored.
     */
    @JvmStatic external fun entryRef(handle: Long, id: Int): String

    /**
     * What became of the entry of an [entryRef] row, and an entry id: (0, its id) when it is there;
     * (1, the id of the entry in its place) when its text changed, to propose that one and not to apply
     * an edit to it; (2, -1) when its headword is gone.
     */
    @JvmStatic external fun findEntry(handle: Long, entryRef: String): IntArray

    /** The entry as it is stored, in the dictionary's own content type, such as JSON or Markdown. */
    @JvmStatic external fun entrySource(handle: Long, id: Int): String

    /** The entry's text, as search sees it. */
    @JvmStatic external fun entryText(handle: Long, id: Int): String

    /**
     * What [entriesHtml] gives for this one entry if its text were [source], in the dictionary's own
     * content type: a user's edit. [headword] is null for the entry's own.
     */
    @JvmStatic external fun entriesHtmlWith(handle: Long, id: Int, headword: String?, source: String): String

    /**
     * Null if [merge] would take [source] as an entry of [headword], else what is wrong with it. An
     * error in the JSON itself starts with its place, `line 3, column 5: `.
     */
    @JvmStatic external fun checkSource(handle: Long, headword: String, source: String): String?

    /** An entry in JSON laid out for an editor, without changing a token. Throws if [text] isn't one. */
    @JvmStatic external fun formatJson(text: String, indent: Int): String
}
