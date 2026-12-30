# Handover

Updated after every milestone so a new session can continue from here.

## Status (2026-11-24): finished at 1.0

The project is feature-frozen and ready to ship as 1.0; what is left are
the owner's steps in [ROADMAP.md](ROADMAP.md) (enable Pages, merge, tag
`v1.0.0`, which publishes the release through `.github/workflows/release.yml`).
After that only reported bugs are fixed. All milestones in PLAN.md are done. `scripts/acceptance.sh` passes all 20
checks, verified from a fresh clone of `claude/nice-brown-acniv0` (1 min
45 s on a 4-core VM). The whole project is in one pull request:
[vincentwesley/little-sql#1](https://github.com/vincentwesley/little-sql/pull/1).

| Suite | Passed | Failed | Rate |
|-------|-------:|-------:|-----:|
| sqllogictest full corpus (622 files), native mode | 5,939,879 | 0 | 100.00 % |
| sqllogictest full corpus (622 files), read mode | 5,729,099 | 0 | 100.00 % |
| sqllogictest CI sample (49 files), native mode | 323,361 | 0 | 100.00 % |
| sqllogictest CI sample (49 files), read mode | 240,267 | 0 | 100.00 % |
| Differential tests vs sqlite3 3.45.1 (22 files, 6 fixtures) | 461 | 0 | 100.00 % |
| Planner: plans identical to sqlite3's `EXPLAIN QUERY PLAN` | 57 | 0 | — |
| Shell scripts identical to sqlite3 (`tests/shell`) | 31 | 0 | — |

Reference: sqlite3 3.45.1 (DECISIONS D25). Numbers come from
`docs/results/*.json` via `node scripts/publish-results.mjs`; never edit them
by hand.

## Where things are

- `crates/littlesql` — the engine, zero dependencies: `storage`, `pager`,
  `wal`, `btree` (read), `btree_write` (insert/split/delete/merge, overflow,
  freelist), `record`, `schema`, `sql/` (lexer, parser, AST), `bind`
  (resolution, planner, view flattening, windows; `bind/single.rs` plans
  one-table queries with SQLite's cost model), `cost` (SQLite's LogEst
  arithmetic and estimates), `plan` (plan + EXPLAIN),
  `exec` (executor, windows), `write` (DDL, DML, constraints, triggers,
  transactions, upsert, RETURNING), `alter`, `attach`, `pragma` (schema
  pragmas and `pragma_*` functions), `check` (integrity check), `fp`
  (long double conversions), `func`, `datetime`, `json`, `db`.
- `crates/littlesql-cli` — the `littlesql` shell.
- `crates/littlesql-wasm` + `playground/` — WebAssembly build and static site.
- `crates/slt` — sqllogictest and differential runners.
- `tests/` — differential suite + fixtures, planner suite, shell scripts,
  write workloads,
  sqllogictest sample list (`tests/slt/SAMPLE`, `MANIFEST.md`, `FLOOR`).
- `scripts/` — `acceptance.sh`, `fetch-sqllogictest.sh`, `slt-full.sh`,
  `build-demo-db.sh`, `build-playground.sh`, `playground-smoke.mjs`,
  `publish-results.mjs`, `write-check.sh`, `crash-check.sh`, `bench.sh`.
- `data/` — the HDB resale CSV (2022 onwards, Singapore Open Data Licence).
- `docs/` — PLAN, DECISIONS (D1–D47), RESEARCH, ACCEPTANCE, results/.

## How to continue

- Environment: `apt-get install -y sqlite3` (must be 3.45.1, as in Ubuntu
  24.04); `rustup` reads `rust-toolchain.toml` (Rust 1.97.0 with the wasm
  target); Node 22 for the playground scripts.
- `scripts/fetch-sqllogictest.sh`, then `scripts/acceptance.sh`.
- After any change that can move a score: `scripts/slt-full.sh`,
  `scripts/acceptance.sh`, `node scripts/publish-results.mjs`,
  `scripts/build-playground.sh`, and commit `docs/results/` with README.

## Known issues

- Join order is greedy; it can pick a worse order than SQLite's for 3+
  table joins with skewed sizes (answers are still correct).
- GROUP BY over a join can choose an index order where SQLite sorts. A
  valid plan, just different from SQLite's; left out of the plan-equality
  suite.
- Page splits are greedy (appends) or even (elsewhere) rather than SQLite's
  three-sibling balance; files are valid but less densely packed after
  random inserts and deletes.
- The CLI has no line editing (no dependencies); `rlwrap` works. Its error
  messages match sqlite3's wording but omit the caret line under the
  failing token (the engine does not track error offsets).
- json_each's `id` and `fullkey` can differ from SQLite's for JSON5
  spellings (`0x1F`, `'quotes'`, `\x41`), which SQLite sizes as written
  (D33); standard JSON matches exactly.
- `EXPLAIN QUERY PLAN` shows nothing for the window-function step, and
  shows `AUTOMATIC HASH INDEX` where SQLite shows a Bloom filter plus an
  automatic covering index.
- Joins are still planned with the greedy heuristics of D16; only
  one-table queries use SQLite's cost model (D46). SQLite's WHERE
  constant propagation (rewriting `s > 0 AND s = 2.5`) is not done, which
  changes a few single-table plans (3 in 6,000 random queries).
- `min(x)` / `max(x)` over an index is computed by a scan; SQLite seeks
  one entry and EXPLAIN says SEARCH where Little SQL says SCAN.
- Rows that tie on every ORDER BY key can come out in a different order
  than sqlite3's (SQL leaves it open).
- `excluded.<generated column>` in an upsert reads NULL; SQLite computes it.
- ATTACH needs a file system, so in the playground (WebAssembly) only
  `ATTACH ':memory:'` works.
- Text is held as Rust strings: invalid UTF-8 (for example a blob cast to
  text) becomes U+FFFD, and text after an embedded NUL is kept where
  SQLite's C-string functions stop at it.
- `AND` / `OR` stop early once the answer is known; SQLite evaluates both
  sides, so an error on the right side (a bad `ESCAPE`, say) can surface
  in sqlite3 and not here.
- `replace(X, '', Y)` with a numeric X: SQLite hands back X still holding
  the text it made, and that value then compares as a number even against
  a TEXT column (`replace(-2.25, '', '') >= ''` is 0 there, 1 here).
- `NULL IN (..., abs(-9223372036854775808))`: SQLite evaluates the whole
  list and reports the overflow; Little SQL stops once the LHS is NULL
  (the same kind of difference as AND / OR above).
- `SELECT y, min(x) FROM t WHERE x IS NULL` over rows that are all NULL:
  SQLite shows `y` from the first row here, Little SQL from the last.
- Foreign keys (DECISIONS D50): `PRAGMA foreign_key_check` without a
  table lists tables newest first, which is SQLite's order only while a
  schema has fewer than ten tables (SQLite walks a hash table); and the
  child scan applies the child column's affinity where SQLite applies the
  parent column's, which matters only when the two differ.
- Foreign key fuzzing in the repo: `scripts/fk-fuzz.sh FIRST LAST`
  (seeds 1 to 2,000 matched sqlite3 on 23 Dec 2026).
- Comparison fuzzing in the repo: `slt fuzz --seed N --count N` runs seeded
  random SELECTs over the `types` fixture through both engines; acceptance
  check A3.2 runs seed 1 with 3,000 queries. On 22 Dec 2026 seeds 1 to 60
  (180,000 queries) matched after the fixes in `tests/differential/regressions.sql`.
- Differential fuzzing (scratch generators, not in the repo): joins,
  aggregates and windows over 4,500 queries, 1,100 write workloads and
  ~12,000 scalar expressions; the only remaining differences are the
  ones listed here and tie order.

## Done and verified

Final pass rate: **5,939,879 / 5,939,879 (100.00 %)** on the full
sqllogictest corpus in native mode; 461 / 461 differential tests.

- M0 Foundations: Cargo workspace, MIT licence, SECURITY.md, README for
  users, CI on GitHub Actions (fmt, clippy, tests, build, acceptance;
  sqlite3 pinned), acceptance script — A0.1–A0.5 pass.
- M1 File format reader: all page sizes, overflow, every serial type,
  UTF-16, WITHOUT ROWID, schema; `.tables` / `.schema` / dumps identical to
  sqlite3 — A1.1–A1.2 pass.
- M2 SQL front end and runner: parser, expressions, functions, read-mode
  sqllogictest with a published score — A2.1–A2.2 pass.
- M3 Joins, grouping, subqueries, views, CTEs (including recursive) — the
  differential suite (A3.1) passes with no known failures.
- M4 Planner and EXPLAIN: index and rowid searches, IN lookups, covering
  indexes, ORDER BY / GROUP BY from index order, hash joins, view
  flattening; 30 plans identical to sqlite3's — A4.1–A4.2 pass.
- M5 Playground: wasm (875 KB), static site, HDB demo database (18 MB,
  credited), per-query plans with loop and row counts, pass rate by
  feature, writes and download; tested in Node and in Chromium —
  A5.1–A5.3 pass. After 1.0 the playground gained three made-up sample
  databases, a schema browser, query history, error hints with fixes,
  sortable results, shortcuts and a phone layout, with its logic in
  `playground/lib/` and tests in `playground/test/` (A5.4).
- M6 Read hardening: read mode reached 100 % on the full corpus, so
  nothing was left to climb; window functions and JSON were then added and
  verified differentially.
- M7 Writes: DDL, DML, constraints (NOT NULL, UNIQUE, PRIMARY KEY, CHECK),
  AUTOINCREMENT, triggers, TEMP views; native mode 100 %; files written by
  Little SQL pass sqlite3's integrity check with identical `.dump` —
  A7.1–A7.2 pass.
- M8 WAL and transactions: WAL commits, statement savepoints, ROLLBACK,
  kill -9 and torn-WAL recovery identical in sqlite3 and Little SQL — A8.1
  passes.
- M9 Performance: profiled and optimized (DECISIONS D26); reads 1–7×,
  writes about 5–6.5× sqlite3 — A9.1 passes.
- After M10 (continued work): savepoints, ALTER TABLE (all four forms,
  rewriting dependent indexes, triggers and views), RAISE() in triggers,
  bound parameters (API and `.parameter`), WHERE-clause constant
  propagation, and a manual GitHub Pages workflow — each compared with
  sqlite3; ALTER TABLE and savepoints are in the write-check workload.
- Later still: the table-valued `json_each` / `json_tree` (also correlated,
  `FROM t, json_each(t.doc)`; DECISIONS D33), the JSON editing functions
  (`json_set`, `json_insert`, `json_replace`, `json_remove`,
  `json_patch`), JSON5 input with escapes kept as written,
  `json_valid(x, flags)` and `json_error_position` (D35; fuzzed against
  sqlite3), shell error messages worded as sqlite3's (D34), and window
  frames with `RANGE n PRECEDING / FOLLOWING` and `EXCLUDE` (D36). Each
  has a differential test file (`json_table`, `json_edit`, `json5`,
  `window_frames`).
- Several files (DECISIONS D37): TEMP tables, indexes, views and triggers,
  ATTACH / DETACH, `db.name` qualifiers, transactions across files,
  `PRAGMA database_list`, per-file pragmas, and SQLite's name-resolution
  rules for views and triggers. The shell gained `.dump` and multi-file
  `.tables` / `.schema` / `.indexes` / `.databases`. Checked by whole-script
  comparisons with sqlite3 (`tests/shell`, `scripts/shell-check.sh`,
  acceptance A7.3), including the `.dump` and integrity check of every
  file the scripts write.
- Real-number conversions use SQLite's long double arithmetic (`fp.rs`,
  D38): literals, CAST, printf, real-to-text and `.dump` give sqlite3's
  exact digits (7,000 random printf cases and 4,000 random literals, all
  identical).
- Planner (D39): SQLite's million-row table assumption and tie rules; the
  planner suite grew from 33 to 57 plans, all identical to sqlite3's.
- Writes, round two: upsert (`ON CONFLICT ... DO NOTHING / DO UPDATE`,
  several clauses), `RETURNING`, `UPDATE ... FROM`, `UPDATE t AS a`,
  `WITH` before UPDATE / DELETE (D40); expression and partial indexes
  kept exact on every write and used by the planner (D41); STRICT tables
  (D45); generated
  columns, virtual and stored, with indexes on them used by the planner
  (D42); `total_changes()` counts trigger changes; an engine panic in the
  shell rolls back and reports instead of exiting (D44).
- Schema pragmas (D43): `index_info`, `index_xinfo`, `table_xinfo`,
  `index_list` in SQLite's order, `dflt_value` as written, and the
  table-valued `pragma_table_info` / `pragma_index_list` / ... (also
  correlated); `unhex()`, `sqlite_source_id()`. EXPLAIN now writes range
  bounds as `>?` / `<?` whether inclusive or not, as SQLite does. Shell
  scripts grew from 7 to 14 (`upsert_returning`, `update_from`,
  `expression_indexes`, `strict`, `generated`, `pragma_functions`,
  `index_planning`), all identical to sqlite3.
- Planner, round two (D46): one-table queries use a port of SQLite's
  cost model and path solver (sorting cost, partial ORDER BY sorts,
  whereShortCut, LIKE/GLOB prefix ranges, IS NULL searches, searches into
  the rowid after an index key, the count(*) index, DISTINCT planning,
  IS NULL folding). Random single-table plans identical to sqlite3's
  went from 71 % to 99.95 %. The random workloads also found a write bug
  (D47: 3-byte index cells), now fixed. Shell scripts: 18.
- M10 Final review: fresh-clone acceptance (19/19), README read-through
  and CLI / playground run as a stranger (fixed: a new empty database
  reported corruption on `.tables`; README test commands), one pull
  request.

## Not done, and why

- **Hosting the playground.** Needs the repository owner to enable GitHub
  Pages; see NEEDS-VIN. CI keeps the built site as a downloadable artifact.
- **`jsonb_*` functions** (which return binary JSON) and **virtual tables**
  other than `json_each` / `json_tree`: not exercised by the corpus; each is
  rejected with a clear "not supported" error rather than approximated.
  Like SQLite's cost model for joins (D46 covers one table), they are out
  of scope for 1.0 (docs/ROADMAP.md).
- **Multi-process access** (file locks, `-shm`): out of scope by design
  (DECISIONS D13).
- **SQLite-grade speed**: would need a bytecode VM and three-sibling
  balancing; the current factor is published in the README.

## Items in NEEDS-VIN.md

- The owner's steps to ship 1.0: merge, enable Pages and run the Pages
  workflow, push the tag `v1.0.0` (steps in docs/NEEDS-VIN.md).
