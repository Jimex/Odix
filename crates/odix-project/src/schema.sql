PRAGMA application_id = 0x4F445850;  -- "ODXP"
PRAGMA user_version = 5;

-- project_id, revision, modified, key_rules, body_rules
CREATE TABLE info (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE entry (
  id         INTEGER PRIMARY KEY,
  uid        BLOB NOT NULL UNIQUE CHECK (length(uid) = 16),
  headword   TEXT NOT NULL,
  norm_key   TEXT NOT NULL,              -- cache for lists, see "Key rules"
  seq        INTEGER NOT NULL CHECK (seq >= 0),               -- see "Order"
  status     INTEGER NOT NULL DEFAULT 0, -- 0 none, 1 draft, 2 needs review, 3 done
  body_hash  BLOB NOT NULL CHECK (length(body_hash) = 8),     -- see "Text and hashes"
  updated_at INTEGER NOT NULL,           -- Unix time, ms
  deleted_at INTEGER                     -- set: deleted, kept as a record
) STRICT;
CREATE UNIQUE INDEX entry_order ON entry (headword, seq) WHERE deleted_at IS NULL;
CREATE INDEX entry_browse ON entry (norm_key, headword, seq) WHERE deleted_at IS NULL;

-- Apart from entry, so that listing never reads text.
CREATE TABLE entry_body (
  entry_id INTEGER PRIMARY KEY REFERENCES entry (id) ON DELETE CASCADE,
  codec    INTEGER NOT NULL,             -- 0 UTF-8, 1 zstd
  data     BLOB NOT NULL
) STRICT;

CREATE TABLE redirect (
  id         INTEGER PRIMARY KEY,
  uid        BLOB NOT NULL UNIQUE CHECK (length(uid) = 16),
  key        TEXT NOT NULL,
  norm_key   TEXT NOT NULL,
  target     TEXT,                       -- every entry of this headword
  target_uid BLOB REFERENCES entry (uid),-- or this entry alone
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER,
  anchor     TEXT,                       -- the id of an element there, see "Anchors"
  CHECK ((target IS NULL) <> (target_uid IS NULL))
) STRICT;
CREATE INDEX redirect_key ON redirect (norm_key) WHERE deleted_at IS NULL;
CREATE INDEX redirect_target ON redirect (target) WHERE target IS NOT NULL;
CREATE INDEX redirect_target_uid ON redirect (target_uid) WHERE target_uid IS NOT NULL;

-- Where entries came from.
CREATE TABLE import (
  id          INTEGER PRIMARY KEY,
  kind        TEXT NOT NULL,             -- mdx, text, odix, patch
  options     TEXT NOT NULL,             -- JSON
  source_note TEXT NOT NULL,             -- JSON for META "source"
  body_rules  TEXT NOT NULL,             -- the rules of the hashes in entry_origin
  tool        TEXT NOT NULL,
  at          INTEGER NOT NULL,
  follows     INTEGER REFERENCES import (id),     -- the import this is a newer version of
  set_id      INTEGER REFERENCES change_set (id), -- its undo step; NULL: it made the project
  header      TEXT,                      -- what was cut from the entries
  footer      TEXT
) STRICT;
CREATE TABLE import_file (               -- the files the records were read from
  import_id INTEGER NOT NULL REFERENCES import (id) ON DELETE CASCADE,
  ord       INTEGER NOT NULL,
  name      TEXT NOT NULL,               -- without its folder
  size      INTEGER NOT NULL,
  sha256    BLOB NOT NULL CHECK (length(sha256) = 32),
  PRIMARY KEY (import_id, ord)
) STRICT, WITHOUT ROWID;
CREATE TABLE entry_origin (
  entry_id  INTEGER NOT NULL REFERENCES entry (id) ON DELETE CASCADE,
  import_id INTEGER NOT NULL REFERENCES import (id),
  record    INTEGER NOT NULL,            -- number in the import, across its files; -1: see "Origins"
  headword  TEXT NOT NULL,               -- as it was then
  body_hash BLOB NOT NULL CHECK (length(body_hash) = 8),      -- as it was then
  PRIMARY KEY (entry_id, import_id, record)
) STRICT, WITHOUT ROWID;

-- Undo and history.
CREATE TABLE change_set (
  id     INTEGER PRIMARY KEY,
  label  TEXT NOT NULL,
  at     INTEGER NOT NULL,
  undone INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE change_item (
  set_id INTEGER NOT NULL REFERENCES change_set (id) ON DELETE CASCADE,
  ord    INTEGER NOT NULL,
  kind   INTEGER NOT NULL,               -- 0 entry, 1 redirect, 2 contents node
  uid    BLOB NOT NULL CHECK (length(uid) = 16),
  row    TEXT,                           -- the other state as JSON, blobs in hex; NULL: the row didn't exist
  codec  INTEGER,                        -- the other text, when the text changed
  body   BLOB,
  PRIMARY KEY (set_id, ord)
) STRICT;
CREATE INDEX change_uid ON change_item (uid, set_id);

-- Markup that was moved from the entries into the templates, see "Moving markup".
CREATE TABLE markup_move (
  id         INTEGER PRIMARY KEY,
  set_id     INTEGER NOT NULL UNIQUE REFERENCES change_set (id) ON DELETE CASCADE, -- its undo step
  cut        TEXT NOT NULL,              -- JSON: what was taken out
  templates  TEXT NOT NULL,              -- JSON: each changed template before and after
  body_rules TEXT NOT NULL               -- the rules of the hashes in moved_entry
) STRICT;
CREATE TABLE moved_entry (               -- the hashes of a text before and after
  entry_id INTEGER NOT NULL REFERENCES entry (id) ON DELETE CASCADE,
  move_id  INTEGER NOT NULL REFERENCES markup_move (id) ON DELETE CASCADE,
  before   BLOB NOT NULL CHECK (length(before) = 8),
  after    BLOB NOT NULL CHECK (length(after) = 8),
  PRIMARY KEY (entry_id, move_id)
) STRICT, WITHOUT ROWID;

-- Contents trees, see "Contents trees".
CREATE TABLE toc_node (
  id           INTEGER PRIMARY KEY,
  uid          BLOB NOT NULL UNIQUE CHECK (length(uid) = 16),
  parent       BLOB REFERENCES toc_node (uid), -- NULL: a tree
  ord          INTEGER NOT NULL,         -- its place among its siblings
  title        TEXT,                     -- NULL: the headword
  target       TEXT,                     -- a word that nothing has yet
  target_index INTEGER,                  -- which entry of that word, when not the first
  target_uid   BLOB REFERENCES entry (uid), -- or the entry
  anchor       TEXT,
  slug         TEXT,
  expanded     INTEGER NOT NULL DEFAULT 0,
  CHECK (target IS NULL OR target_uid IS NULL),
  CHECK (target_index IS NULL OR target IS NOT NULL)
) STRICT;
CREATE INDEX toc_children ON toc_node (parent, ord);
CREATE INDEX toc_target ON toc_node (target_uid) WHERE target_uid IS NOT NULL;
