# Next session: Little SQL

## Status
- Status: In review
- Updated: 2026-12-22
- This session (22 Dec, manager bug hunt): comparison fuzzing against sqlite3 3.45.1 found 13 wrong answers, all fixed with a regression case each in `tests/differential/regressions.sql` (17 cases fail on main): sum() of text like '3.0', scalar min() ties, min/max/nullif ignoring collation, GROUP BY showing the last row instead of the first (D17 rewritten), bare columns beside a min()/max() with other aggregates, real sums that overflow (NULL), CAST(text AS NUMERIC) past 2^51, replace() with an empty pattern or NULL replacement, printf %q/%w of NULL, zero-padded Inf and %c of '', `X AND 0` folded by the parser, and -2^63 as a real grouping apart from the integer. New `slt fuzz --seed N --count N` and acceptance check A3.2 (seed 1, 3,000 queries); seeds 1 to 60 match. Full corpus unchanged: 5,939,879 / 0 native, 5,729,099 / 0 read. Draft PR from `review/2026-12-22-fuzz-fixes` into main.
- Next step: Vin merges that draft, then follows docs/NEEDS-VIN.md (Pages, tag v1.0.0)
- Waiting on Vin: merge the 22 Dec draft; enable GitHub Pages and run "Publish the playground"; push tag v1.0.0; decide what to do about PR #1's 33 commits authored as "Claude"

## Before anything
Read this file, `CLAUDE.md`, `docs/HANDOVER.md` and `docs/NEEDS-VIN.md`. Engine features are frozen at 1.0 (`docs/ROADMAP.md`): only real bug fixes. Vin approved one playground upgrade past 1.0 on 2026-12-14 (this PR); nothing more is planned.

## How to work here
- Rust toolchain pinned in `rust-toolchain.toml`; `scripts/acceptance.sh` runs every check (needs sqlite3 3.45.1 for the comparison checks).
- Quick checks: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Playground tests: `node --test playground/test/*.test.mjs` (the sample-database tests need the wasm built: `cargo build --release --target wasm32-unknown-unknown -p littlesql-wasm`).
- Every tracked file name must be valid on Windows (CI step "File names work on Windows").

## Known gaps
- The playground has been checked in a real browser (2026-12-16, headless Chromium + axe, 375px and desktop, dark and light), not yet on a real phone.
See `docs/HANDOVER.md` (tie order, invalid UTF-8 text, AND/OR short-circuit past an error).
