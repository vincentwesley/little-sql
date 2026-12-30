//! Seeded comparison fuzzing: random SELECTs over the `types` fixture (every
//! storage class and affinity in one table), run through sqlite3 and Little
//! SQL by the differential runner. The same seed always gives the same
//! queries, so a CI failure can be replayed with `slt fuzz --seed N`.
//!
//! Expressions stay inside what both engines are meant to agree on. Left
//! out on purpose (see docs/HANDOVER.md, Known issues): `abs()` (its
//! integer overflow error can hide behind AND/OR short-circuiting, which
//! SQLite does not do), NUL bytes inside text, and blob-to-text casts of
//! invalid UTF-8.

/// SplitMix64: small, fast and the same on every platform.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.next() % 100 < pct
    }
    fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.below(xs.len())]
    }
}

const COLS: &[&str] = &["id", "i", "r", "n", "tx", "any_"];
const INTS: &[&str] = &[
    "0",
    "1",
    "-1",
    "2",
    "3",
    "7",
    "10",
    "-5",
    "100",
    "9223372036854775807",
    "-9223372036854775808",
    "2147483648",
    "4294967296",
];
const REALS: &[&str] = &[
    "0.0", "1.5", "-2.25", "0.1", "1e308", "-0.0", "3.0", "2.5", "1e15", "123.456", "-1e-300",
    "0.5",
];
const STRS: &[&str] = &[
    "''", "'abc'", "'ABC'", "'1'", "'1.0'", "' 9 '", "'12abc'", "'0x1F'", "'a%'", "'_b'", "'%'",
    "'1e3'", "'-0'", "'  42  '", "'abc '", "'Ab'",
];
const BLOBS: &[&str] = &["x'41'", "x''", "x'3132'"];

fn lit(r: &mut Rng) -> String {
    match r.below(100) {
        0..=34 => r.pick(INTS),
        35..=54 => r.pick(REALS),
        55..=84 => r.pick(STRS),
        85..=91 => "NULL",
        _ => r.pick(BLOBS),
    }
    .to_string()
}

fn expr(r: &mut Rng, depth: u32) -> String {
    if depth == 0 || r.chance(25) {
        return if r.chance(60) {
            r.pick(COLS).to_string()
        } else {
            lit(r)
        };
    }
    let d = depth - 1;
    match r.below(16) {
        0 => {
            let op = r.pick(&["+", "-", "*", "/", "%"]);
            format!("({} {op} {})", expr(r, d), expr(r, d))
        }
        1 => {
            let op = r.pick(&["=", "<>", "<", "<=", ">", ">=", "IS", "IS NOT", "==", "!="]);
            format!("({} {op} {})", expr(r, d), expr(r, d))
        }
        2 => {
            let op = r.pick(&["AND", "OR"]);
            format!("({} {op} {})", expr(r, d), expr(r, d))
        }
        3 => format!("(NOT {})", expr(r, d)),
        4 => format!("(-{})", expr(r, d)),
        5 => {
            let f = r.pick(&[
                "length", "lower", "upper", "typeof", "hex", "quote", "round", "trim", "unicode",
                "sign",
            ]);
            format!("{f}({})", expr(r, d))
        }
        6 => {
            let t = r.pick(&["INTEGER", "REAL", "TEXT", "NUMERIC", "INT", "FLOAT"]);
            format!("CAST({} AS {t})", expr(r, d))
        }
        7 => format!("({} || {})", expr(r, d), expr(r, d)),
        8 => format!("coalesce({}, {})", expr(r, d), expr(r, d)),
        9 => format!("nullif({}, {})", expr(r, d), expr(r, d)),
        10 => format!(
            "CASE WHEN {} THEN {} ELSE {} END",
            expr(r, d),
            expr(r, d),
            expr(r, d)
        ),
        11 => {
            let not = r.pick(&["", "NOT "]);
            format!(
                "({} {not}BETWEEN {} AND {})",
                expr(r, d),
                expr(r, d),
                expr(r, d)
            )
        }
        12 => {
            let not = r.pick(&["", "NOT "]);
            format!(
                "({} {not}IN ({}, {}, {}))",
                expr(r, d),
                expr(r, d),
                expr(r, d),
                expr(r, d)
            )
        }
        13 => {
            let op = r.pick(&["LIKE", "GLOB", "NOT LIKE"]);
            format!("({} {op} {})", expr(r, d), expr(r, d))
        }
        14 => func(r, d),
        _ => {
            let op = r.pick(&["&", "|", "<<", ">>"]);
            format!("({} {op} {})", expr(r, d), expr(r, d))
        }
    }
}

fn func(r: &mut Rng, d: u32) -> String {
    match r.below(9) {
        0 => {
            let start = r.pick(&["0", "1", "2", "-1", "-3", "100"]);
            let len = if r.chance(60) {
                format!(", {}", r.pick(&["0", "1", "2", "-1", "-2"]))
            } else {
                String::new()
            };
            format!("substr({}, {start}{len})", expr(r, d))
        }
        // A non-empty pattern: with an empty one SQLite returns its first
        // argument still holding the text it made, which then compares as a
        // number even against TEXT columns (a known difference).
        1 => {
            let pat = r.pick(&["'a'", "'1'", "'.'", "' '", "'0'", "'b'"]);
            format!("replace({}, {pat}, {})", expr(r, d), expr(r, d))
        }
        2 => {
            let f = r.pick(&[
                "%d", "%.2f", "%s", "%5s", "%-5d", "%x", "%e", "%g", "%q", "%05.1f", "%i", "%Q",
                "%w",
            ]);
            format!("printf('{f}', {})", expr(r, d))
        }
        3 => {
            let digits = r.pick(&["0", "1", "2", "-1", "20"]);
            format!("round({}, {digits})", expr(r, d))
        }
        4 => format!("concat({}, {})", expr(r, d), expr(r, d)),
        5 => format!("({} LIKE {} ESCAPE '!')", expr(r, d), expr(r, d)),
        6 => format!("iif({}, {}, {})", expr(r, d), expr(r, d), expr(r, d)),
        _ => {
            let f = r.pick(&["instr", "max", "min", "ifnull", "mod", "power"]);
            format!("{f}({}, {})", expr(r, d), expr(r, d))
        }
    }
}

/// A differential test file with `count` random queries for `seed`.
pub fn generate(seed: u64, count: usize) -> String {
    let mut r = Rng(seed);
    let mut out = String::from("-- fixture: types\n");
    for _ in 0..count {
        let q = match r.below(100) {
            0..=49 => format!(
                "SELECT id, {}, {} FROM t;",
                expr(&mut r, 3),
                expr(&mut r, 2)
            ),
            50..=69 => format!("SELECT id FROM t WHERE {};", expr(&mut r, 3)),
            70..=84 => {
                let agg = r.pick(&["sum", "total", "min", "max", "avg", "count"]);
                format!(
                    "SELECT {}, count(*), {agg}({}) FROM t GROUP BY 1;",
                    expr(&mut r, 2),
                    expr(&mut r, 2)
                )
            }
            _ => format!("SELECT {};", expr(&mut r, 4)),
        };
        out.push_str(&q);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_queries() {
        assert_eq!(generate(7, 50), generate(7, 50));
        assert_ne!(generate(7, 50), generate(8, 50));
        let text = generate(1, 200);
        assert!(text.starts_with("-- fixture: types\n"));
        assert_eq!(text.lines().count(), 201);
        assert!(text.lines().skip(1).all(|l| l.ends_with(';')));
    }
}
