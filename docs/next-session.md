# Next session: Little SQL

## Status
- Status: In review
- Updated: 2026-12-21
- This session (21 Dec, manager): added `.devpulse.json` so the DevPulse hub shows a one-line description and a cover picture for this project (the repo has no GitHub description). Earlier: first real-browser check of the playground (headless Chromium, 375px and 1280px, dark and light): queries, results, the error box and the Test results tab all work, no console errors. Fixed the four accessibility problems axe found (run-key hint and line numbers under 4.5:1 contrast, query plan and Test results panel not reachable by keyboard, a blank table header); README screenshot retaken on the new page. Draft PR from `claude/project-thread-f0gl0y` into the playground PR's branch
- Next step: Vin merges top of the stack down: #4 → #3 → #2 → #1 (Squash and merge), then follows docs/NEEDS-VIN.md (Pages, tag v1.0.0)
- Waiting on Vin: merge #4 → #3 → #2 → #1 (each lands in a branch that is still open); enable GitHub Pages and run "Publish the playground"; push tag v1.0.0; decide what to do about PR #1's 33 commits authored as "Claude"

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
