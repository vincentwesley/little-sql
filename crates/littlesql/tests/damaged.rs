//! Files the engine must refuse politely: damaged, cut short, or using a
//! format feature it can read but not write. Each case once crashed the
//! engine, asked for gigabytes of memory, or quietly broke the file.

use littlesql::btree::{parse_cell, read_payload, PageRef};
use littlesql::pager::Pager;
use littlesql::storage::MemStorage;
use littlesql::Database;

/// A small database image with one table of 40 rows, some with long text.
fn sample() -> Vec<u8> {
    let db = Database::memory();
    db.execute(
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 40)
         INSERT INTO t SELECT i, printf('%.*c', i * 30, 'x') FROM n;",
    )
    .unwrap();
    db.to_bytes().unwrap()
}

fn put32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_be_bytes());
}

fn get32(b: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn page_size(b: &[u8]) -> usize {
    match u16::from_be_bytes([b[16], b[17]]) {
        1 => 65536,
        n => n as usize,
    }
}

fn err_text(r: littlesql::Result<Vec<littlesql::ResultSet>>) -> String {
    match r {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.to_string(),
    }
}

/// Auto-vacuum files carry pointer-map pages that every write must keep
/// in step. This engine doesn't, and sqlite3 then reported "Bad ptr map
/// entry" on files changed here, so such files open read-only (D51).
#[test]
fn auto_vacuum_files_open_read_only() {
    let mut bytes = sample();
    put32(&mut bytes, 52, 3); // largest root page: auto-vacuum is on
    let db = Database::from_bytes(bytes.clone()).unwrap();
    assert_eq!(
        db.query("SELECT count(*) FROM t").unwrap().rows[0][0].to_text(),
        "40"
    );
    for sql in [
        "CREATE TABLE q(x)",
        "INSERT INTO t(b) VALUES('new')",
        "DELETE FROM t WHERE a < 10",
        "BEGIN; UPDATE t SET b = 'y'; COMMIT;",
    ] {
        let msg = err_text(db.execute(sql));
        assert!(
            msg.contains("readonly") && msg.contains("auto-vacuum"),
            "{sql}: {msg}"
        );
    }
    let _ = db.execute("ROLLBACK");
    assert_eq!(db.to_bytes().unwrap(), bytes, "the image must be untouched");

    // The same for a file on disk: the CLI and the library's open().
    let dir = std::env::temp_dir().join(format!("littlesql-damaged-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("autovac.db");
    std::fs::write(&path, &bytes).unwrap();
    {
        let db = Database::open(&path).unwrap();
        let msg = err_text(db.execute("INSERT INTO t(b) VALUES('new')"));
        assert!(msg.contains("auto-vacuum"), "{msg}");
        assert_eq!(
            db.query("SELECT max(a) FROM t").unwrap().rows[0][0].to_text(),
            "40"
        );
    }
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    assert!(
        !std::path::Path::new(&wal).exists(),
        "no WAL file may be left behind"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// SQLite treats a write version above 2 as "read-only for this version".
#[test]
fn unknown_write_version_opens_read_only() {
    let mut bytes = sample();
    bytes[18] = 3;
    let db = Database::from_bytes(bytes.clone()).unwrap();
    assert_eq!(
        db.query("SELECT count(*) FROM t").unwrap().rows[0][0].to_text(),
        "40"
    );
    let msg = err_text(db.execute("INSERT INTO t(b) VALUES('new')"));
    assert!(
        msg.contains("readonly") && msg.contains("write version 3"),
        "{msg}"
    );
    assert_eq!(db.to_bytes().unwrap(), bytes);
}

/// A trusted header size beyond the end of the file means the file was cut
/// short. The integrity check used to size its page table from that claim
/// (tens of gigabytes for a damaged header).
#[test]
fn header_claiming_more_pages_than_the_file_is_corrupt() {
    let mut bytes = sample();
    let pages = (bytes.len() / page_size(&bytes)) as u32;
    let counter = get32(&bytes, 24);
    put32(&mut bytes, 92, counter); // the header's size counts as valid
    put32(&mut bytes, 28, 0x7fff_ffff);
    let msg = match Database::from_bytes(bytes.clone()) {
        Ok(_) => panic!("a cut-short file must not open"),
        Err(e) => e.to_string(),
    };
    assert!(
        msg.contains("2147483647") && msg.contains(&pages.to_string()),
        "{msg}"
    );

    // A real cut: the header still says the old size.
    let mut cut = sample();
    let counter = get32(&cut, 24);
    put32(&mut cut, 92, counter);
    put32(&mut cut, 28, pages);
    cut.truncate(page_size(&cut) * (pages as usize - 1));
    assert!(Database::from_bytes(cut).is_err());

    // An untrusted size (counters differ) is ignored, as in SQLite.
    let mut stale = sample();
    let other = get32(&stale, 24).wrapping_add(1);
    put32(&mut stale, 92, other);
    put32(&mut stale, 28, 0x7fff_ffff);
    let db = Database::from_bytes(stale).unwrap();
    assert_eq!(
        db.query("PRAGMA integrity_check").unwrap().rows[0][0].to_text(),
        "ok"
    );
}

/// A cell may claim any payload size; reserving that much memory before
/// reading aborted the process (or the playground's engine).
#[test]
fn payload_claim_larger_than_the_file_is_corrupt() {
    let db = Database::memory();
    db.execute("CREATE TABLE t(b BLOB); INSERT INTO t VALUES (zeroblob(20000));")
        .unwrap();
    let bytes = db.to_bytes().unwrap();
    let pager = Pager::open(Box::new(MemStorage::new(bytes)), None, false).unwrap();
    let page = PageRef::load(&pager, 2).unwrap(); // t's root, one cell
    let off = page.cell_offset(0).unwrap();
    let mut cell = parse_cell(&page.data, off, page.kind(), pager.usable_size()).unwrap();
    assert!(cell.overflow != 0);
    assert!(read_payload(&pager, &page, &cell).is_ok());
    cell.payload_size = 1 << 50;
    let msg = match read_payload(&pager, &page, &cell) {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.to_string(),
    };
    assert!(msg.contains("more than the file holds"), "{msg}");
}

/// A freelist trunk page whose leaf count points past the page made the
/// next page allocation index out of bounds.
#[test]
fn damaged_freelist_trunk_is_corrupt_not_a_crash() {
    let db = Database::memory();
    db.execute(
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b BLOB);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30)
         INSERT INTO t SELECT i, zeroblob(3000) FROM n;
         DELETE FROM t WHERE a > 5;",
    )
    .unwrap();
    let mut bytes = db.to_bytes().unwrap();
    let trunk = get32(&bytes, 32);
    assert!(trunk != 0, "the deletes leave a freelist");
    let ps = page_size(&bytes);
    put32(&mut bytes, (trunk as usize - 1) * ps + 4, 0xffff_ffff);
    let db = Database::from_bytes(bytes).unwrap();
    let msg = err_text(db.execute("INSERT INTO t VALUES (100, zeroblob(3000))"));
    assert!(msg.contains("freelist trunk"), "{msg}");
}

/// Cell pointers that make cells overlap: deleting a row laid the page out
/// again and ran past its start.
#[test]
fn overlapping_cells_are_corrupt_not_a_crash() {
    let db = Database::memory();
    db.execute(
        "CREATE TABLE t(a INTEGER PRIMARY KEY, b TEXT);
         INSERT INTO t VALUES (1, 'a'), (2, 'b'), (3, printf('%.*c', 900, 'x')),
                              (4, 'd'), (5, 'e'), (6, 'f'), (7, 'g');",
    )
    .unwrap();
    let mut bytes = db.to_bytes().unwrap();
    let ps = page_size(&bytes);
    let base = ps; // page 2, the table's only page
    let ncells = u16::from_be_bytes([bytes[base + 3], bytes[base + 4]]) as usize;
    assert_eq!(ncells, 7);
    // Every pointer names the 900-byte cell: seven of them cannot fit.
    let big = [bytes[base + 8 + 4], bytes[base + 8 + 5]];
    for k in 0..ncells {
        bytes[base + 8 + 2 * k..base + 10 + 2 * k].copy_from_slice(&big);
    }
    let db = Database::from_bytes(bytes).unwrap();
    let msg = err_text(db.execute("DELETE FROM t WHERE a = 3"));
    assert!(
        msg.contains("overlap") || msg.contains("malformed") || msg.contains("corrupt"),
        "{msg}"
    );
}
