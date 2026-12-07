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

char *odix_headword(const OdixDict *d, uint32_t id);
/* Headwords of entries from .. from + count, each ended by U+001E. */
char *odix_headwords(const OdixDict *d, uint32_t from, uint32_t count);
/* The entries' HTML: the shared page head, then each entry with its header and footer. */
char *odix_entries_html(const OdixDict *d, const uint32_t *ids, size_t len);
/* One entry's body as HTML, without the page head, header or footer. */
char *odix_entry_html(const OdixDict *d, uint32_t id);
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
/* NULL if pattern is a valid Rust regex, else the error message (free it). */
char *odix_check_pattern(const char *pattern);

/* Converts an MDX file to <out_dir>/<mdx name>.odix; returns a JSON report. Keys ignore exactly the
   characters in strip_chars. case_mode: -1 follows the MDX's KeyCaseSensitive, 0 folds case, 1 keeps it.
   level: zstd level. fts: add a full-text index. resources: pack the MDD files and loose files next to
   the MDX into <out_dir>/<mdx name>.res.zip. */
char *odix_convert(const char *mdx, const char *out_dir, const char *strip_chars, int32_t case_mode,
                   int32_t level, int32_t fts, int32_t resources);
/* Applies patch files (one path per line) to an ODIX file and rebuilds it in place; returns a JSON
   report. Close every handle of the file afterwards and open it again. */
char *odix_merge(const char *odix, const char *patches, const char *resources_add, int32_t level,
                 int32_t backup, int32_t force, int32_t strict);
/* The base_hash of an entry: XXH3-64 of its HTML, as 16 lowercase hex digits. */
char *odix_entry_hash(const OdixDict *d, uint32_t id);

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
