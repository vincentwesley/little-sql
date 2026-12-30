# Changelog

## [Unreleased]

**Engine:**

- Fixed: writing to an auto-vacuum database broke its pointer map, so
  sqlite3 reported the file as corrupt. Such files (and files with a newer
  write version) now open read-only, with an error that says why and how
  to turn auto-vacuum off (DECISIONS D51).
- Fixed: some damaged files crashed the engine or asked for gigabytes of
  memory (a header size past the end of the file, a cell claiming a huge
  payload, a damaged freelist page, overlapping cells). They now give a
  "database disk image is malformed" style error.
- Fixed: odd SQL could hang the playground, ask for gigabytes of memory or
  crash it: results past 1 GB (`group_concat`, `||`, `replace`, `hex` and
  others), 100,000-term `UNION ALL`, very long `a + b + c ...` chains, and a
  mistake inside many nested FROM-subqueries (2^n work). SQLite's limits and
  messages now apply: "string or blob too big", "too many terms in compound
  SELECT", "expression tree is too large (maximum depth 1000)" (DECISIONS
  D52). `hex` is about 15 times faster.
- Foreign keys are enforced after `PRAGMA foreign_keys = ON`, as SQLite
  does: immediate and deferred keys (`DEFERRABLE INITIALLY DEFERRED`,
  `PRAGMA defer_foreign_keys`), every ON DELETE / ON UPDATE action
  (CASCADE, SET NULL, SET DEFAULT, RESTRICT, NO ACTION), keys on several
  columns and on WITHOUT ROWID tables, tables that refer to themselves,
  DROP TABLE of a parent, and SQLite's "foreign key mismatch" errors.
  New pragmas: `foreign_keys`, `defer_foreign_keys`, `foreign_key_list`
  (also as `pragma_foreign_key_list`) and `foreign_key_check`. Compared
  with sqlite3 by a new fuzzer, `scripts/fk-fuzz.sh` (DECISIONS D50).
- Fixed: `UPDATE t SET id = NULL` on an INTEGER PRIMARY KEY now fails with
  "datatype mismatch" (it kept the old value); an UPDATE that changes a
  column of the index it scans visits rows in rowid order, as SQLite does
  (`UPDATE t SET id = id + 1` no longer fails on a UNIQUE `id`); UPDATE OR
  REPLACE starts from the row now at a key when an earlier row of the same
  statement moved there.

**Playground:**

- Three made-up sample databases next to the HDB demo: Kopitiam orders,
  Library loans and School grades, each with its own examples. They are
  built in the browser from SQL when picked, so they cost no download, and
  come out the same every time.
- A schema browser with row counts, indexes and a filter (`Ctrl+K`); a
  column click types its name into the editor, ▶ shows a table's first rows.
- Query history kept in the browser's local storage: search it, load an
  entry, step through it with `Alt+↑` / `Alt+↓`. Drafts are kept per
  database.
- Errors say what went wrong in plain words, point at the line, and offer a
  one-click fix for a likely typo (a misspelled keyword, table, column or
  function, or a value in double quotes).
- Results: sortable columns, row numbers, Download CSV next to Copy CSV, a
  click shows a long value whole; the query plan folds away.
- Run the selection or just the statement at the cursor; line numbers;
  `Ctrl+/` comments lines out, `Tab` indents; `?` lists every shortcut.
- Works at phone width: schema and history fold under one button, the run
  bar stays in view, touch-sized controls.
- New acceptance check A5.4: `node --test playground/test/*.test.mjs`.

## [1.0.0]

The first release: a SQLite-compatible database engine written from
scratch in Rust, with no dependencies, as a command-line shell and a
browser playground.

**Scores** (against SQLite 3.45.1):

- sqllogictest, the SQLite project's corpus: 100 % of 5,939,879 applicable
  records with Little SQL running every statement, and 100 % of 5,729,099
  queries on files written by sqlite3.
- 443/443 differential tests, 57/57 query plans and 31 whole shell scripts
  identical to sqlite3's output.

**What it does:**

- Reads and writes real SQLite files: every page size, overflow pages,
  UTF-8 and UTF-16, WITHOUT ROWID tables, the freelist and the write-ahead
  log (with crash recovery). Files it writes pass sqlite3's integrity check.
- SQL: joins, subqueries, CTEs (also recursive), views, window functions,
  JSON (including `json_each` / `json_tree`), aggregates, date and time
  functions, and SQLite's exact type, collation and number formatting rules.
- Writes: DDL and DML, constraints, upsert, `RETURNING`, `UPDATE ... FROM`,
  triggers, transactions and savepoints, `ALTER TABLE`, STRICT tables,
  generated columns, expression and partial indexes, TEMP objects and
  `ATTACH`.
- A query planner that follows SQLite's no-statistics rules, with SQLite's
  own cost model for single-table queries; `EXPLAIN QUERY PLAN` output
  matches sqlite3's.
- The `littlesql` shell, compatible with sqlite3's output modes and error
  messages, plus `.dump`, `.schema`, `.tables` and plan trees with row
  counts.
- A WebAssembly playground with a demo database of Singapore HDB resale
  prices, per-query plans, writes and download.

**Final hardening:** differential fuzzing against sqlite3 (thousands of
random queries, write workloads and scalar expressions) found and fixed
per-constraint `ON CONFLICT` clauses, SQLite's constraint-check order,
BLOB-affinity comparisons, AUTOINCREMENT with skipped rows, several
`ALTER TABLE` edge cases, and printf / math / date function details;
`timediff()` and `soundex()` were added. The playground gained copy as
CSV, one-click table queries, a mobile layout and accessible tabs.

**Known limits:** joins use simpler planning heuristics than SQLite (same
answers, sometimes different plans), no `jsonb_*` functions, no foreign key
enforcement, one process at a time, and queries run a few times slower than
sqlite3. The full list is in the README.
