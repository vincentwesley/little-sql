# Next session: Little SQL

## Status
- Status: In review
- Updated: 2026-12-12
- This session: removed two stray empty files at the repo root whose names (`SELECT printf(...)`) are invalid on Windows, so the Windows release build and a clone on Vin's PC would fail; CI now rejects such names; every GitHub Action pinned to a commit SHA
- Next step: Vin merges this PR into PR #1's branch, then PR #1, then follows docs/NEEDS-VIN.md (Pages, tag v1.0.0)
- Waiting on Vin: merge; enable GitHub Pages and run "Publish the playground"; push tag v1.0.0. Also decide what to do about PR #1's 33 commits authored as "Claude" (your rule is vincentwesley only; same question as mosspdf and gfx-kit)

## Before anything
Read this file, `CLAUDE.md`, `docs/HANDOVER.md` and `docs/NEEDS-VIN.md`. Features are frozen at 1.0 (`docs/ROADMAP.md`): only real bug fixes from here.

## How to work here
- Rust toolchain pinned in `rust-toolchain.toml`; `scripts/acceptance.sh` runs every check (needs sqlite3 3.45.1 for the comparison checks).
- Quick checks: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Every tracked file name must be valid on Windows (CI step "File names work on Windows").

## Known gaps
See `docs/HANDOVER.md` (tie order, invalid UTF-8 text, AND/OR short-circuit past an error).
