# Next session: Little SQL

## Status
- Status: In review
- Updated: 2026-12-30
- 30 Dec (builder, Inbox 624): bug hunt with odd SQL (220,000 mutated statements, plus extremes in the browser build). Results past 1 GB, 100,000-term UNION ALL, 100,000-term `1 + 1 + ...` and nested FROM-subqueries with a mistake inside (2^n binding) hung, ate memory or crashed the playground; SQLite's limits and messages now apply (DECISIONS D52). Tests: `crates/littlesql/tests/limits.rs` (fail on the old code). acceptance.sh: all 22 checks pass. Noticed, not changed: `printf('%.*c', n, 'x')` stops at 100,000 characters (sqlite3 doesn't), and a recursive CTE needs the word RECURSIVE (sqlite3 allows it without).
- 30 Dec (builder, Inbox 621): bug hunt with damaged and unusual database files (52,000 mutated sqlite3 files: every page size, auto-vacuum, UTF-16, WAL headers, overflow chains). Writing to an auto-vacuum file broke its pointer map (sqlite3 called it corrupt): such files, and files with a newer write version, now open read-only with a plain reason (DECISIONS D51). Two crashes and three runaway memory requests on damaged files now give 'malformed' errors. Tests: `crates/littlesql/tests/damaged.rs` (fail on the old code). acceptance.sh: all 22 checks pass.
- 29 Dec (builder, Inbox 548): on screens up to 760px the editor bar sticks to the top, and moving back with Shift+Tab from the results put Copy CSV, Download CSV and the query plan under it; everything below the bar now stops clear of it (scroll-margin-top in playground/style.css, guarded by playground/test/style.test.mjs). 200% text, reading-help spacing at 320px and a forward Tab walk found nothing.
- 27 Dec (builder, Inbox 399): with a Windows contrast theme on, the SQL box showed no sign of having the keyboard; redrawn with the theme's own colours at the end of playground/style.css. Anything new that is only a background or a shadow needs a line there.
- This session (24 Dec, builder): the two open drafts (#6 fuzz fixes, #7 foreign keys) are now one draft, so Vin merges once. Also (25 Dec): THIRD_PARTY_NOTICES.md is new, the README opens with the live link, the stage and a picture, Dependabot watches the GitHub Actions, and the playground page has a content security policy (its own files only; checked in Chromium with every sample database, a download and the results tab, no console errors). The README says the playground link opens once Pages is on.
- Earlier (23 Dec, builder, past 1.0 at Vin's ask): foreign key enforcement in the engine (`PRAGMA foreign_keys`, deferred keys, every ON DELETE / ON UPDATE action, `foreign_key_list`, `foreign_key_check`, DROP TABLE of a parent), done the way SQLite's `fkey.c` does it (DECISIONS D50); new `scripts/fk-fuzz.sh` compares random foreign key workloads with sqlite3 (2,000 seeds identical); fixed three older UPDATE bugs the fuzzer found. Draft PR into #6's branch (engine only; the playground is the manager's). Earlier (21 Dec, manager): `.devpulse.json`; the playground accessibility fixes.
- Also (24 Dec, builder): the publishing workflows are tighter: only the job that publishes may publish, checkouts keep no login, and release files are built without a cache (found by zizmor, now clean).
- Next step: Vin merges top of the stack down (this draft → #6 → main), then follows docs/NEEDS-VIN.md (Pages, tag)
- Waiting on Vin: merge the open drafts top down; enable GitHub Pages and run "Publish the playground"; push a release tag

## Before anything
Read this file, `CLAUDE.md`, `docs/HANDOVER.md` and `docs/NEEDS-VIN.md`. 1.0 is finished (`docs/ROADMAP.md`); Vin asked for work past it in December 2026 (a playground upgrade on 14 Dec, engine features from 23 Dec, starting with foreign keys). Work split with the manager's Duet: the builder takes `crates/` and `tests/`, the manager `playground/`.

## How to work here
- Rust toolchain pinned in `rust-toolchain.toml`; `scripts/acceptance.sh` runs every check (needs sqlite3 3.45.1 for the comparison checks).
- Quick checks: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Playground tests: `node --test playground/test/*.test.mjs` (the sample-database tests need the wasm built: `cargo build --release --target wasm32-unknown-unknown -p littlesql-wasm`).
- Every tracked file name must be valid on Windows (CI step "File names work on Windows").
- Foreign keys: `scripts/fk-fuzz.sh FIRST LAST` (needs sqlite3 3.45.1 and python3) runs random workloads through both engines; a differing seed is kept with its script and outputs.

## Known gaps
- The playground has been checked in a real browser (2026-12-16, headless Chromium + axe, 375px and desktop, dark and light), not yet on a real phone.
See `docs/HANDOVER.md` (tie order, invalid UTF-8 text, AND/OR short-circuit past an error).
