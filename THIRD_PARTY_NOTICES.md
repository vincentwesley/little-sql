# Third-party notices

Little SQL's engine, command-line tool, WebAssembly build and playground use no third-party code: there are no crates or npm packages from anyone else (CI check A0.4 fails if one appears). This file lists everything else.

## Shipped

| Item | Licence | Where |
|---|---|---|
| Resale flat prices based on registration date from Jan-2017 onwards, from [data.gov.sg](https://data.gov.sg/datasets/d_8b84c4ee58e3cfc0ece0d773c8ca6abc/view), accessed 12 November 2026 | [Singapore Open Data Licence version 1.0](https://data.gov.sg/open-data-licence) | `data/`, and the playground's HDB demo database |

The other sample databases are made up for this project. The Vin's Atelier logo is not third-party and not MIT: see [NOTICE.md](NOTICE.md).

## Used only for testing (nothing from these is in the repository or the playground)

| Item | Licence | Where |
|---|---|---|
| [sqllogictest](https://sqlite.org/sqllogictest) corpus, (c) 2008 D. Richard Hipp, from the [gregrahn/sqllogictest](https://github.com/gregrahn/sqllogictest) mirror at a pinned commit | GPL, BSD, MIT or CC0, whichever suits; used here under CC0 | downloaded by `scripts/fetch-sqllogictest.sh` |
| `sqlite3` 3.45.1, the reference the results are compared with | Public domain | installed by CI |

## Build tools

Rust (MIT or Apache-2.0) and the GitHub Actions named in `.github/workflows/` (MIT; `dtolnay/rust-toolchain` is MIT, `Swatinem/rust-cache` is LGPL-3.0), none of which ship.

Little SQL is an independent project, not affiliated with or endorsed by the SQLite project. "SQLite" is a trademark of Hipp, Wyrick & Company, Inc.
