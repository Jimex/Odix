/*
 * odix.h: the C API of the ODIX reader and converter (crates/odix-ffi, built as
 * odix_ffi.dll / libodix_ffi.so / libodix_ffi.dylib).
 *
 * - Strings in and out are UTF-8 and NUL-terminated.
 * - A dictionary is an opaque OdixDict* from odix_open, freed by odix_close.
 *   A handle may be used from several threads at once.
 * - Returned strings belong to the caller: free them with odix_free_string.
 *   Entry id arrays come back through ids/len out parameters: free them with
 *   odix_free_ids.
 * - On failure, calls that return a pointer return NULL and calls that return
 *   int32_t return -1; odix_last_error() then gives the message.
 * - Rows: fields separated by U+001F, each row ended by U+001E.
 * - Flags (int32_t) are 0 for false, anything else for true.
 */
#ifndef ODIX_H
#define ODIX_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct OdixDict OdixDict;

/* The message of the last failed call on this thread. Not to be freed. */
const char *odix_last_error(void);
/* The library's version, such as "0.1.0". Not to be freed. */
const char *odix_version(void);

void odix_free_string(char *s);
void odix_free_ids(uint32_t *ids, size_t len);

/* Opens an ODIX file; NULL if it is missing or not an ODIX file. */
OdixDict *odix_open(const char *path);
void odix_close(OdixDict *d);

/* Number of entries, or -1. */
int64_t odix_entry_count(const OdixDict *d);
/* META as JSON, with "uuid", "key_count" and "format" added. */
char *odix_meta_json(const OdixDict *d);

/* Entry ids whose key equals the normalized query; entries whose headword is the query as typed first. */
int32_t odix_lookup(const OdixDict *d, const char *query, uint32_t **ids, size_t *len);
/* Rows of (display headword, entry id) for keys starting with the query (equal to it when exact). limit counts rows. */
char *odix_match_keyword(const OdixDict *d, const char *query, int32_t limit, int32_t exact);
/* Rows of (index in dicts, display headword, entry id): odix_match_keyword over n dictionaries. */
char *odix_group_match_keyword(const OdixDict *const *dicts, size_t n, const char *query, int32_t limit, int32_t exact);

/* The place in entry id that query leads to, for a redirect such as @@@LINK=word#anchor: the id of an
   element there, to scroll to once the page has loaded; "" when the entry opens at its start. query is
   what was looked up, or the display headword of the row chosen. */
char *odix_anchor(const OdixDict *d, const char *query, uint32_t id);

char *odix_headword(const OdixDict *d, uint32_t id);
/* Headwords of entries from .. from + count, each ended by U+001E. */
char *odix_headwords(const OdixDict *d, uint32_t from, uint32_t count);
/* The entries' HTML: the shared page head, then each entry with its header and footer. */
char *odix_entries_html(const OdixDict *d, const uint32_t *ids, size_t len);
/* One entry's body as HTML, without the page head, header or footer. */
char *odix_entry_html(const OdixDict *d, uint32_t id);

/* Pages with the application's own HTML, CSS and scripts; docs/page-assembly.md has the slots and
   their order. host_json holds the additions as JSON: {"html_attrs", "body_attrs", "links",
   "extensions"}, all optional; NULL adds nothing. An unknown field in it is an error. */
/* A whole page, which dispatches odix:entries once it has loaded. entries_html is NULL for the
   file's own entries. Otherwise it is a finished entries fragment, that is, the result of
   odix_entries_fragment with the same host_json, edited or not: it goes in as it is (no links
   mapped, no templates, no entry_start or entry_end) and ids are only what odix:entries reports. */
char *odix_page(const OdixDict *d, const uint32_t *ids, size_t len, const char *entries_html, const char *host_json);
/* The entries for a page of the application's own: each in its entry header and footer, with links
   mapped and the host's entry_start and entry_end around it. No page head. */
char *odix_entries_fragment(const OdixDict *d, const uint32_t *ids, size_t len, const char *host_json);
/* The dictionary's "page_head", "body_header" or "body_footer", filled in and with links mapped;
   "" when it has none. */
char *odix_page_part(const OdixDict *d, const char *part, const char *host_json);
/* The odix:entries event for a page of the application's own. script: a <script> element that
   dispatches it once the document has loaded; else JavaScript that dispatches it when it is run. */
char *odix_entries_event(const uint32_t *ids, size_t len, int32_t script);
/* The path in the resource ZIP that a link names (res://, sound:// or relative), decoded; NULL when
   it is not to a resource. Paths are case-sensitive: look for exactly this name. */
char *odix_resource_path(const char *link);
/* For applications that choose to accept links whose case doesn't match, after an exact lookup has
   failed: names are the ZIP's member names separated by U+001E. 0 with the name in found (free it),
   1 when none matches, -1 on failure, also when several names differ only in case. */
int32_t odix_find_resource_ignoring_case(const char *path, const char *names, char **found);

/* Contents trees (the TOCS section), for browsing the dictionary. Nothing is read on open, and each
   call reads only what it returns. Nodes are numbers of this file: like entry ids, they change with
   every rebuild and must not be stored. */
/* The trees as rows of (root node, name); "" when the file has none. The name is "" when the author
   gave none: then show a word of your own. The root isn't shown, only the nodes below it. */
char *odix_toc_trees(const OdixDict *d);
/* The nodes directly below a node, as rows of (node, entry id, title, anchor, flags). The entry id is
   "" for a heading, which opens nothing. The anchor is the id of an element in the entry to scroll to,
   as from odix_anchor, or "". flags: 1 when the node has nodes below it, 2 when it is open at the
   start; else it is closed. Titles are plain text. */
char *odix_toc_children(const OdixDict *d, uint32_t node);
/* The way to a node in the same rows: the root of its tree first, the node itself last. */
char *odix_toc_path(const OdixDict *d, uint32_t node);
/* The nodes that open an entry, in the order of the trees, to show where the reader is (free them with
   odix_free_ids). None when the file has no trees. */
int32_t odix_toc_nodes_of_entry(const OdixDict *d, uint32_t id, uint32_t **nodes, size_t *len);
/* The node of a link toc://slug in an entry: 0 with the node, 1 when there is none, -1 on failure.
   link is the whole link or only the slug. Open its entry; for a heading, show it in the tree. */
int32_t odix_toc_node_of_slug(const OdixDict *d, const char *link, uint32_t *node);

/* Reads the sections a lookup touches into the OS cache on a background thread. */
void odix_prefetch(const OdixDict *d);
/* text folded by the dictionary's key normalization, as its keys are. */
char *odix_normalize(const OdixDict *d, const char *text);

/* Full-text search through the file's own index: entry ids, best first. None when it has no index. */
int32_t odix_search(const OdixDict *d, const char *query, int32_t limit, uint32_t **ids, size_t *len);
/* Entry ids in from .. from + count matching pattern (Rust regex, dot matches newlines) in the
   headword (in_word) or the content (in_content; its text when strip_html). */
int32_t odix_scan(const OdixDict *d, uint32_t from, uint32_t count, const char *pattern, int32_t ignore_case,
                  int32_t in_word, int32_t in_content, int32_t strip_html, uint32_t **ids, size_t *len);
/* Sorted entry ids reached through a variant or redirect key matching pattern. */
int32_t odix_scan_variants(const OdixDict *d, const char *pattern, int32_t ignore_case, uint32_t **ids, size_t *len);
/* Rows of (redirect as spelled in the source, entry id) for the variant and redirect keys matching
   pattern, in key order; headwords are not among them. limit counts rows. */
char *odix_match_variants(const OdixDict *d, const char *pattern, int32_t ignore_case, int32_t limit);
/* NULL if pattern is a valid Rust regex, else the error message (free it). */
char *odix_check_pattern(const char *pattern);

/* Converts an MDX file to <out_dir>/<mdx name>.odix; returns a JSON report. Keys ignore exactly the
   characters in strip_chars. case_mode: -1 follows the MDX's KeyCaseSensitive, 0 folds case, 1 keeps it.
   level: zstd level. fts: add a full-text index. resources: pack the MDD files and loose files next to
   the MDX into <out_dir>/<mdx name>.res.zip. A contents file that belongs to the MDX (docs/toc-input.md)
   becomes contents trees; "toc" in the report says what became of it, and is null without one. */
char *odix_convert(const char *mdx, const char *out_dir, const char *strip_chars, int32_t case_mode,
                   int32_t level, int32_t fts, int32_t resources);
/* Applies patch files (one path per line) to an ODIX file and rebuilds it in place; returns a JSON
   report. Close every handle of the file afterwards and open it again. A patch with HTML fails for a
   dictionary of plain text or JSON, and one with JSON for any other; "conflicts" in the report lists
   the changes that were skipped. */
char *odix_merge(const char *odix, const char *patches, const char *resources_add, int32_t level,
                 int32_t backup, int32_t force, int32_t strict);
/* The base_hash of an entry: XXH3-64 of its HTML, or of the entry as it is stored when the entries
   are JSON (META "content" is "json"), as 16 lowercase hex digits. */
char *odix_entry_hash(const OdixDict *d, uint32_t id);

/* Entries and their users' edits. Entry ids change with every rebuild and must not be stored. */
/* Which entry this is, to find it again in a later build: one row of (headword, base_hash,
   occurrence, hint). Occurrence counts entries with the same headword and hash and is nearly always 0;
   hint is the entry's place among all entries of its headword. Store it with what is the dictionary's
   own, its META "uuid" or the application's record of it. */
char *odix_entry_ref(const OdixDict *d, uint32_t id);
/* The entry of such a row: 0 with its id; 1 when the headword has no entry with this text any more,
   with the id of the one in its place, to propose it and not to apply an edit to it; 2 when the
   headword is gone (id stays as it was); -1 on failure, also when entry_ref isn't such a row. */
int32_t odix_find_entry(const OdixDict *d, const char *entry_ref, uint32_t *id);
/* The entry as it is stored, in the dictionary's own content type: JSON without spaces, compact HTML
   with its markers, Markdown. */
char *odix_entry_source(const OdixDict *d, uint32_t id);
/* The entry's text, as search sees it. */
char *odix_entry_text(const OdixDict *d, uint32_t id);
/* What odix_entries_html gives for this one entry if its text were source: a user's edit. source is
   in the dictionary's own content type. headword is NULL for the entry's own. JSON that can't be shown
   comes in the plain form with data-odix-error, as entries of the file do. */
char *odix_entries_html_with(const OdixDict *d, uint32_t id, const char *headword, const char *source);
/* NULL if a merge would take source as an entry of this headword, else what is wrong with it (free
   it). An error in the JSON itself starts with its place, "line 3, column 5: ". The other content types
   take any text. A failure of the call gives a message too. */
char *odix_check_source(const OdixDict *d, const char *headword, const char *source);
/* An entry in JSON laid out for an editor: a line for each field and item, indent spaces (0 to 16) for
   each level. No token changes, so neither does the base_hash. NULL if text isn't an entry in JSON. */
char *odix_format_json(const char *text, int32_t indent);

/* The dictionary author's own data (the USER section): named items the format gives no
   meaning. Nothing is read on open. */
/* The items as a JSON array of {"name", "size", "stored"}, in name order; "[]" when none. */
char *odix_user_items(const OdixDict *d);
/* One item: 0 with its bytes in data/len (free them with odix_free_bytes), 1 when there is
   no item of that name, -1 on failure. */
int32_t odix_user_item(const OdixDict *d, const char *name, uint8_t **data, size_t *len);
void odix_free_bytes(uint8_t *data, size_t len);

#ifdef __cplusplus
}
#endif

#endif /* ODIX_H */
