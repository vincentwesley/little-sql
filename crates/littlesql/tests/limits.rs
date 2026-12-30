//! SQL the playground must answer with an error, quickly and without
//! crashing: results past SQLite's length limit, huge compound SELECTs,
//! very tall expressions and nested subqueries with a mistake inside.
//! Each case once hung the engine, asked for gigabytes of memory, or
//! overflowed the stack.

use std::time::{Duration, Instant};

use littlesql::Database;

/// Debug builds use far more stack per level than the release builds people
/// run (the browser build has 1 MB): give each case room to show the limit.
fn roomy(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

fn err_text(db: &Database, sql: &str) -> String {
    match db.execute(sql) {
        Ok(_) => panic!("expected an error from {}", &sql[..sql.len().min(80)]),
        Err(e) => e.to_string(),
    }
}

fn one(db: &Database, sql: &str) -> String {
    let rs = db.execute(sql).unwrap();
    rs.last().unwrap().rows[0][0].to_text()
}

#[test]
fn replace_that_would_pass_the_length_limit_is_refused_up_front() {
    let db = Database::memory();
    // 2,000 zeros, each becoming 600,000 characters: 1.2 billion characters.
    let e = err_text(
        &db,
        "SELECT length(replace(hex(zeroblob(1000)), '0', hex(zeroblob(300000))))",
    );
    assert!(e.contains("string or blob too big"), "{e}");
    assert_eq!(
        one(&db, "SELECT length(replace(hex(zeroblob(10)), '0', 'abc'))"),
        "60"
    );
}

#[test]
fn group_concat_stops_at_the_length_limit() {
    let db = Database::memory();
    // 1,100 rows of a million characters: a 1.1 GB result.
    let e = err_text(
        &db,
        "WITH RECURSIVE big(v) AS (SELECT hex(zeroblob(500000))),
              n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1100)
         SELECT length(group_concat(v)) FROM n, big",
    );
    assert!(e.contains("string or blob too big"), "{e}");
}

#[test]
fn compound_select_with_more_than_500_terms_is_refused() {
    let db = Database::memory();
    let ok = format!(
        "SELECT count(*) FROM (SELECT 1{})",
        " UNION ALL SELECT 1".repeat(499)
    );
    assert_eq!(one(&db, &ok), "500");
    // 100,000 terms used to overflow the stack.
    let too_many = format!("SELECT 1{}", " UNION ALL SELECT 1".repeat(100_000));
    let e = err_text(&db, &too_many);
    assert!(e.contains("too many terms in compound SELECT"), "{e}");
}

#[test]
fn expression_taller_than_1000_is_refused() {
    roomy(expression_taller_than_1000);
}

fn expression_taller_than_1000() {
    let db = Database::memory();
    let ok = format!("SELECT {}", vec!["1"; 999].join(" + "));
    assert_eq!(one(&db, &ok), "999");
    // 100,000 terms parse in a loop but used to overflow the stack later.
    for op in [" + ", " || ", " AND "] {
        let tall = format!("SELECT {}", vec!["1"; 100_000].join(op));
        let e = err_text(&db, &tall);
        assert!(e.contains("expression tree is too large"), "{op}: {e}");
    }
    let in_subquery = format!(
        "SELECT 1 WHERE 1 IN (SELECT {})",
        vec!["1"; 5000].join(" + ")
    );
    let e = err_text(&db, &in_subquery);
    assert!(e.contains("expression tree is too large"), "{e}");
}

#[test]
fn mistake_inside_nested_subqueries_is_reported_quickly() {
    let db = Database::memory();
    let nest = |n: usize, inner: &str| {
        format!(
            "SELECT * FROM {}(SELECT {inner}){}",
            "(SELECT * FROM ".repeat(n),
            ")".repeat(n)
        )
    };
    let start = Instant::now();
    // Each level used to be bound twice: 2^30 tries before the error.
    let e = err_text(&db, &nest(30, "nosuch"));
    assert!(e.contains("no such column: nosuch"), "{e}");
    // Past the nesting limit: the same blow-up, then the limit's error.
    let e = err_text(&db, &nest(60, "1"));
    assert!(e.contains("nesting is too deep"), "{e}");
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(one(&db, &nest(40, "1")), "1");
}
