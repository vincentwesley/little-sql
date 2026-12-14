# Next session: Little SQL

## Status
- Status: In review
- Updated: 2026-12-14
- This session: playground upgrade (Vin asked to take Little SQL past 1.0 with a nicer playground): three made-up sample databases built in the browser (Kopitiam, Library, School), schema browser, query history and per-database drafts in localStorage, plain-language error hints with one-click typo fixes, sortable results with row numbers and CSV download, run selection / statement at cursor, line numbers and shortcuts (`?`), phone layout. Logic in `playground/lib/`, 33 Node tests in `playground/test/` (new acceptance check A5.4). Draft PR stacked on PR #2
- Next step: Vin looks at the playground in a browser (desktop and phone), then merges PR #2, PR #1, then this PR, and follows docs/NEEDS-VIN.md (Pages, tag v1.0.0)
- Waiting on Vin: merge order #2 → #1 → playground PR; enable GitHub Pages and run "Publish the playground"; push tag v1.0.0; decide what to do about PR #1's 33 commits authored as "Claude". The README screenshot (`docs/images/playground.png`) shows the old page: retake it once the new one is live

## Before anything
Read this file, `CLAUDE.md`, `docs/HANDOVER.md` and `docs/NEEDS-VIN.md`. Engine features are frozen at 1.0 (`docs/ROADMAP.md`): only real bug fixes. Vin approved one playground upgrade past 1.0 on 2026-12-14 (this PR); nothing more is planned.

## How to work here
- Rust toolchain pinned in `rust-toolchain.toml`; `scripts/acceptance.sh` runs every check (needs sqlite3 3.45.1 for the comparison checks).
- Quick checks: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Playground tests: `node --test playground/test/*.test.mjs` (the sample-database tests need the wasm built: `cargo build --release --target wasm32-unknown-unknown -p littlesql-wasm`).
- Every tracked file name must be valid on Windows (CI step "File names work on Windows").

## Known gaps
- The playground was checked in Node (unit tests, smoke test, a simulated page) but not yet in a real browser.
See `docs/HANDOVER.md` (tie order, invalid UTF-8 text, AND/OR short-circuit past an error).
