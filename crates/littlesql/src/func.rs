//! Built-in scalar and aggregate functions, with SQLite's semantics.

use crate::error::{Error, Result};
use crate::value::{fmt_real, hash_key, real_to_int, Collation, Value};
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::HashSet;

pub type ScalarFn = fn(&[Value]) -> Result<Value>;

/// Look up a scalar function. `Ok(None)` means there is no function with
/// that name; an error means the name exists but not with `nargs` arguments.
/// Longest string or blob a value may hold, as SQLite's default
/// SQLITE_MAX_LENGTH: anything longer is "string or blob too big".
pub const MAX_LENGTH: usize = 1_000_000_000;

/// The error for a result longer than [`MAX_LENGTH`].
pub fn too_big() -> Error {
    Error::Runtime("string or blob too big".into())
}

/// Bytes a text or blob value holds (0 for other values).
pub fn value_len(v: &Value) -> usize {
    match v {
        Value::Text(t) => t.len(),
        Value::Blob(b) => b.len(),
        _ => 0,
    }
}

pub fn lookup_scalar(name: &str, nargs: usize) -> Result<Option<ScalarFn>> {
    // (name, min args, max args, implementation)
    const N: usize = usize::MAX;
    let table: &[(&str, usize, usize, ScalarFn)] = &[
        ("abs", 1, 1, f_abs),
        ("coalesce", 2, N, f_coalesce),
        ("ifnull", 2, 2, f_coalesce),
        ("nullif", 2, 2, f_nullif),
        ("iif", 2, 3, f_iif),
        ("if", 2, 3, f_iif),
        ("length", 1, 1, f_length),
        ("octet_length", 1, 1, f_octet_length),
        ("lower", 1, 1, f_lower),
        ("upper", 1, 1, f_upper),
        ("substr", 2, 3, f_substr),
        ("substring", 2, 3, f_substr),
        ("trim", 1, 2, f_trim),
        ("ltrim", 1, 2, f_ltrim),
        ("rtrim", 1, 2, f_rtrim),
        ("replace", 3, 3, f_replace),
        ("instr", 2, 2, f_instr),
        ("round", 1, 2, f_round),
        ("typeof", 1, 1, f_typeof),
        ("hex", 1, 1, f_hex),
        ("unhex", 1, 2, f_unhex),
        ("quote", 1, 1, f_quote),
        ("min", 2, N, f_min),
        ("max", 2, N, f_max),
        ("random", 0, 0, f_random),
        ("zeroblob", 1, 1, f_zeroblob),
        ("randomblob", 1, 1, f_randomblob),
        ("changes", 0, 0, f_changes),
        ("total_changes", 0, 0, f_total_changes),
        ("last_insert_rowid", 0, 0, f_last_insert_rowid),
        ("char", 0, N, f_char),
        ("unicode", 1, 1, f_unicode),
        ("like", 2, 3, f_like),
        ("glob", 2, 2, f_glob),
        ("printf", 1, N, f_printf),
        ("format", 1, N, f_printf),
        ("sign", 1, 1, f_sign),
        ("likely", 1, 1, f_first),
        ("unlikely", 1, 1, f_first),
        ("soundex", 1, 1, f_soundex),
        ("likelihood", 2, 2, f_first),
        ("concat", 1, N, f_concat),
        ("concat_ws", 2, N, f_concat_ws),
        ("sqlite_version", 0, 0, f_version),
        ("sqlite_source_id", 0, 0, f_version),
        ("ceil", 1, 1, f_ceil),
        ("ceiling", 1, 1, f_ceil),
        ("floor", 1, 1, f_floor),
        ("trunc", 1, 1, f_trunc),
        ("sqrt", 1, 1, f_sqrt),
        ("exp", 1, 1, f_exp),
        ("ln", 1, 1, f_ln),
        ("log", 1, 2, f_log),
        ("log10", 1, 1, f_log10),
        ("log2", 1, 1, f_log2),
        ("power", 2, 2, f_pow),
        ("pow", 2, 2, f_pow),
        ("mod", 2, 2, f_mod),
        ("pi", 0, 0, f_pi),
        ("sin", 1, 1, f_sin),
        ("cos", 1, 1, f_cos),
        ("tan", 1, 1, f_tan),
        ("asin", 1, 1, f_asin),
        ("acos", 1, 1, f_acos),
        ("atan", 1, 1, f_atan),
        ("atan2", 2, 2, f_atan2),
        ("degrees", 1, 1, f_degrees),
        ("radians", 1, 1, f_radians),
        ("date", 0, N, crate::datetime::f_date),
        ("time", 0, N, crate::datetime::f_time),
        ("datetime", 0, N, crate::datetime::f_datetime),
        ("raise", 2, 2, f_raise),
        ("json", 1, 1, crate::json::f_json),
        ("json_valid", 1, 2, crate::json::f_json_valid),
        (
            "json_error_position",
            1,
            1,
            crate::json::f_json_error_position,
        ),
        ("json_type", 1, 2, crate::json::f_json_type),
        ("json_extract", 2, N, crate::json::f_json_extract),
        ("json_array", 0, N, crate::json::f_json_array),
        ("json_object", 0, N, crate::json::f_json_object),
        ("json_array_length", 1, 2, crate::json::f_json_array_length),
        ("json_quote", 1, 1, crate::json::f_json_quote),
        ("json_set", 1, N, crate::json::f_json_set),
        ("json_insert", 1, N, crate::json::f_json_insert),
        ("json_replace", 1, N, crate::json::f_json_replace),
        ("json_remove", 1, N, crate::json::f_json_remove),
        ("json_patch", 2, 2, crate::json::f_json_patch),
        ("->", 2, 2, crate::json::f_arrow),
        ("->>", 2, 2, crate::json::f_arrow2),
        ("json_sub", 1, 1, crate::json::f_json_sub),
        (
            "json_sub_container",
            1,
            1,
            crate::json::f_json_sub_container,
        ),
        ("julianday", 0, N, crate::datetime::f_julianday),
        ("unixepoch", 0, N, crate::datetime::f_unixepoch),
        ("timediff", 2, 2, crate::datetime::f_timediff),
        ("strftime", 1, N, crate::datetime::f_strftime),
        ("current_date", 0, 0, crate::datetime::f_date),
        ("current_time", 0, 0, crate::datetime::f_time),
        ("current_timestamp", 0, 0, crate::datetime::f_datetime),
    ];
    let mut found = false;
    for (n, min, max, f) in table {
        if *n == name {
            found = true;
            if nargs >= *min && nargs <= *max {
                return Ok(Some(*f));
            }
        }
    }
    if found {
        return Err(Error::Sql(format!(
            "wrong number of arguments to function {name}()"
        )));
    }
    Ok(None)
}

fn text_arg(v: &Value) -> String {
    v.to_text()
}

fn f_first(a: &[Value]) -> Result<Value> {
    Ok(a[0].clone())
}

fn f_abs(a: &[Value]) -> Result<Value> {
    Ok(match &a[0] {
        Value::Null => Value::Null,
        Value::Int(i) => Value::Int(
            i.checked_abs()
                .ok_or_else(|| Error::Runtime("integer overflow".into()))?,
        ),
        v => Value::Real(v.to_real().abs()),
    })
}

fn f_coalesce(a: &[Value]) -> Result<Value> {
    Ok(a.iter()
        .find(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Null))
}

fn f_nullif(a: &[Value]) -> Result<Value> {
    nullif_in(a, Collation::Binary)
}

fn nullif_in(a: &[Value], coll: Collation) -> Result<Value> {
    if !a[0].is_null() && !a[1].is_null() && a[0].compare(&a[1], coll) == Ordering::Equal {
        Ok(Value::Null)
    } else {
        Ok(a[0].clone())
    }
}

fn f_iif(a: &[Value]) -> Result<Value> {
    if a[0].truth() == Some(true) {
        Ok(a[1].clone())
    } else {
        Ok(a.get(2).cloned().unwrap_or(Value::Null))
    }
}

fn f_length(a: &[Value]) -> Result<Value> {
    Ok(match &a[0] {
        Value::Null => Value::Null,
        Value::Blob(b) => Value::Int(b.len() as i64),
        Value::Text(s) => Value::Int(s.split('\0').next().unwrap_or("").chars().count() as i64),
        v => Value::Int(v.to_text().chars().count() as i64),
    })
}

fn f_octet_length(a: &[Value]) -> Result<Value> {
    Ok(match &a[0] {
        Value::Null => Value::Null,
        Value::Blob(b) => Value::Int(b.len() as i64),
        v => Value::Int(v.to_text().len() as i64),
    })
}

fn f_lower(a: &[Value]) -> Result<Value> {
    Ok(match &a[0] {
        Value::Null => Value::Null,
        v => Value::text(text_arg(v).to_ascii_lowercase()),
    })
}

fn f_upper(a: &[Value]) -> Result<Value> {
    Ok(match &a[0] {
        Value::Null => Value::Null,
        v => Value::text(text_arg(v).to_ascii_uppercase()),
    })
}

fn f_substr(a: &[Value]) -> Result<Value> {
    if a[0].is_null() || a[1].is_null() || a.get(2).is_some_and(|v| v.is_null()) {
        return Ok(Value::Null);
    }
    // An empty blob has no data pointer in SQLite: the result is NULL.
    if matches!(&a[0], Value::Blob(b) if b.is_empty()) {
        return Ok(Value::Null);
    }
    let blob = matches!(a[0], Value::Blob(_));
    let chars: Vec<char> = if blob {
        Vec::new()
    } else {
        text_arg(&a[0]).chars().collect()
    };
    let bytes: &[u8] = if let Value::Blob(b) = &a[0] { b } else { &[] };
    let len = if blob { bytes.len() } else { chars.len() } as i64;
    // SQLite reads both as 32-bit ints; the length defaults to its
    // SQLITE_LIMIT_LENGTH.
    let mut p1 = a[1].to_int() as i32 as i64;
    let mut p2 = a.get(2).map_or(1_000_000_000, |v| v.to_int() as i32 as i64);
    let neg_p2 = p2 < 0;
    if neg_p2 {
        p2 = p2.saturating_neg();
    }
    if p1 < 0 {
        p1 = p1.saturating_add(len);
        if p1 < 0 {
            p2 = p2.saturating_add(p1).max(0);
            p1 = 0;
        }
    } else if p1 > 0 {
        p1 -= 1;
    } else if p2 > 0 {
        p2 -= 1;
    }
    if neg_p2 {
        p1 -= p2;
        if p1 < 0 {
            p2 += p1;
            p1 = 0;
        }
    }
    let start = p1.clamp(0, len) as usize;
    let end = p1.saturating_add(p2.max(0)).clamp(0, len) as usize;
    Ok(if blob {
        Value::blob(&bytes[start..end])
    } else {
        Value::text(chars[start..end].iter().collect::<String>())
    })
}

fn trim_impl(a: &[Value], left: bool, right: bool) -> Result<Value> {
    if a[0].is_null() {
        return Ok(Value::Null);
    }
    let s = text_arg(&a[0]);
    let set: Vec<char> = match a.get(1) {
        Some(Value::Null) => return Ok(Value::Null),
        Some(v) => text_arg(v).chars().collect(),
        None => vec![' '],
    };
    let mut r: &str = &s;
    if left {
        r = r.trim_start_matches(|c| set.contains(&c));
    }
    if right {
        r = r.trim_end_matches(|c| set.contains(&c));
    }
    Ok(Value::text(r))
}

fn f_trim(a: &[Value]) -> Result<Value> {
    trim_impl(a, true, true)
}

fn f_ltrim(a: &[Value]) -> Result<Value> {
    trim_impl(a, true, false)
}

fn f_rtrim(a: &[Value]) -> Result<Value> {
    trim_impl(a, false, true)
}

fn f_replace(a: &[Value]) -> Result<Value> {
    // SQLite's replaceFunc checks in this order: a NULL string or pattern
    // gives NULL; an empty pattern (as a C string, so one that starts with
    // a NUL byte too) returns the first argument unchanged, even when the
    // replacement is NULL; only then does a NULL replacement give NULL.
    if a[0].is_null() || a[1].is_null() {
        return Ok(Value::Null);
    }
    let (s, from) = (text_arg(&a[0]), text_arg(&a[1]));
    if from.is_empty() || from.starts_with('\0') {
        // SQLite hands back the argument itself: a number keeps its type
        // (typeof(replace(1, '', 'x')) is integer); a blob was turned into
        // text by reading it as text first.
        return Ok(match &a[0] {
            Value::Blob(_) => Value::text(s),
            other => other.clone(),
        });
    }
    if a[2].is_null() {
        return Ok(Value::Null);
    }
    let to = text_arg(&a[2]);
    if to.len() > from.len() {
        // Count first: the result must not be built past the limit.
        let grows = s.matches(from.as_str()).count() as u64 * (to.len() - from.len()) as u64;
        if s.len() as u64 + grows > MAX_LENGTH as u64 {
            return Err(too_big());
        }
    }
    Ok(Value::text(s.replace(&from, &to)))
}

fn f_instr(a: &[Value]) -> Result<Value> {
    if a[0].is_null() || a[1].is_null() {
        return Ok(Value::Null);
    }
    if let (Value::Blob(h), Value::Blob(n)) = (&a[0], &a[1]) {
        if n.is_empty() {
            return Ok(Value::Int(1));
        }
        let pos = h.windows(n.len()).position(|w| w == n.as_ref());
        return Ok(Value::Int(pos.map_or(0, |p| p as i64 + 1)));
    }
    let (h, n) = (text_arg(&a[0]), text_arg(&a[1]));
    Ok(Value::Int(match h.find(&n) {
        Some(byte) => h[..byte].chars().count() as i64 + 1,
        None => 0,
    }))
}

fn f_round(a: &[Value]) -> Result<Value> {
    if a[0].is_null() {
        return Ok(Value::Null);
    }
    let n = match a.get(1) {
        Some(Value::Null) => return Ok(Value::Null),
        // A 32-bit int in SQLite.
        Some(v) => (v.to_int() as i32).clamp(0, 30) as usize,
        None => 0,
    };
    let r = a[0].to_real();
    if !(-4503599627370496.0..=4503599627370496.0).contains(&r) {
        return Ok(Value::Real(r));
    }
    if n == 0 {
        return Ok(Value::Real(
            (r + if r < 0.0 { -0.5 } else { 0.5 }) as i64 as f64,
        ));
    }
    // SQLite prints with "%!.*f" and parses the text back.
    let text = fmt_float(r.abs(), 'f', n, true, false);
    let v: f64 = crate::fp::atof(&text);
    Ok(Value::Real(if r < 0.0 { -v } else { v }))
}

/// Round digits from `fp::decode` to `n` significant digits.
pub(crate) fn round_digits_pub((d, exp): (Vec<u8>, i32), n: i64) -> (Vec<u8>, i32) {
    round_digits(d, exp, n)
}

/// Keep `n` significant digits, rounding half up as SQLite's printf does.
/// Returns the digits and the (possibly bumped) exponent.
fn round_digits(mut d: Vec<u8>, mut exp: i32, n: i64) -> (Vec<u8>, i32) {
    if n < 0 {
        return (vec![0], exp + 1);
    }
    let n = n as usize;
    if n >= d.len() {
        d.resize(n.max(1), 0);
        return (d, exp);
    }
    let up = d[n] >= 5;
    d.truncate(n);
    if up {
        let mut i = n;
        loop {
            if i == 0 {
                d.insert(0, 1);
                d.truncate(n.max(1));
                exp += 1;
                break;
            }
            i -= 1;
            if d[i] == 9 {
                d[i] = 0;
            } else {
                d[i] += 1;
                break;
            }
        }
    }
    if d.is_empty() {
        d.push(0);
    }
    (d, exp)
}

/// SQLite 3.45's rounding step in `sqlite3FpDecode`: `round` digits
/// (negative: that many after the decimal point; 0: none at all, which is
/// why `%.0f` truncates), capped at `max`; `point` is the position of
/// the decimal point counted from the first digit.
fn fp_round(mut d: Vec<u8>, mut point: i32, round: i32, max: i32) -> (Vec<u8>, i32) {
    let mut r = round;
    if r < 0 {
        r = point - r;
        if r == 0 && d[0] >= 5 {
            r = 1;
            d.insert(0, 0);
            point += 1;
        }
    }
    if r > 0 && ((r as usize) < d.len() || d.len() > max as usize) {
        let n = r.min(max) as usize;
        let up = d[n] >= 5;
        d.truncate(n);
        if up {
            let mut i = n;
            loop {
                if i == 0 {
                    d.insert(0, 1);
                    point += 1;
                    break;
                }
                i -= 1;
                if d[i] == 9 {
                    d[i] = 0;
                } else {
                    d[i] += 1;
                    break;
                }
            }
        }
    }
    while d.len() > 1 && *d.last().unwrap() == 0 {
        d.pop();
    }
    (d, point)
}

/// Format a finite, non-negative number like SQLite 3.45's printf
/// conversions `%f`, `%e` and `%g`, digits from `fp::decode`.
pub(crate) fn fmt_float(x: f64, conv: char, prec: usize, bang: bool, alt: bool) -> String {
    if x.is_infinite() {
        return "Inf".into();
    }
    if x.is_nan() {
        return "NaN".into();
    }
    let max = if bang { 26 } else { 16 };
    let (d0, point0) = if x == 0.0 {
        (vec![0u8], 1)
    } else {
        let (d, first) = crate::fp::decode(x);
        (d, first + 1)
    };
    let p = prec as i32;
    let round = match conv {
        'f' => -p,
        'e' | 'E' => p + 1,
        // %.0g, like %.0f, asks for no rounding at all (3.45 behaviour).
        _ => p,
    };
    let (d, point) = if x == 0.0 {
        (d0, point0)
    } else {
        fp_round(d0, point0, round, max)
    };
    fmt_digits(d, point, x == 0.0, conv, prec, bang, alt)
}

/// Lay out decoded digits `d` (the decimal point after `point` of them) as
/// `%f`, `%e` or `%g`.
fn fmt_digits(
    d: Vec<u8>,
    point: i32,
    zero: bool,
    conv: char,
    prec: usize,
    bang: bool,
    alt: bool,
) -> String {
    let p = prec as i32;
    let digit = |i: i64| -> char {
        if i >= 0 && (i as usize) < d.len() {
            (b'0' + d[i as usize]) as char
        } else {
            '0'
        }
    };
    let exp = if zero { 0 } else { point - 1 };
    // %g picks %e or %f from the exponent, with the precision in
    // significant digits.
    let (form, prec) = match conv {
        'g' | 'G' => {
            let g = p.max(1);
            if exp < -4 || exp >= g {
                ('e', (g - 1) as usize)
            } else {
                ('f', (g - 1 - exp).max(0) as usize)
            }
        }
        'e' | 'E' => ('e', prec),
        _ => ('f', prec),
    };
    let show_point = prec > 0 || alt || bang;
    let mut out = String::new();
    if form == 'f' {
        if exp < 0 {
            out.push('0');
        } else {
            for i in 0..=exp as i64 {
                out.push(digit(i));
            }
        }
        if show_point {
            out.push('.');
        }
        for k in 0..prec as i64 {
            out.push(digit(exp as i64 + 1 + k));
        }
    } else {
        out.push(digit(0));
        if show_point {
            out.push('.');
        }
        for k in 1..=prec as i64 {
            out.push(digit(k));
        }
    }
    // Trailing zeros go for %g (unless `#`) and, with `!`, for %f and %e;
    // a bare point then goes too, or with `!` keeps one zero.
    let rtz = if matches!(conv, 'g' | 'G') {
        !alt
    } else {
        bang
    };
    if rtz && show_point {
        while out.ends_with('0') && out.contains('.') {
            out.pop();
        }
        if out.ends_with('.') {
            if bang {
                out.push('0');
            } else {
                out.pop();
            }
        }
    }
    if form == 'e' {
        out.push('e');
        out.push(if exp < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", exp.abs()));
    }
    if conv.is_ascii_uppercase() {
        out = out.to_uppercase();
    }
    out
}

fn f_typeof(a: &[Value]) -> Result<Value> {
    Ok(Value::text(a[0].type_name()))
}

fn f_hex(a: &[Value]) -> Result<Value> {
    let bytes: Vec<u8> = match &a[0] {
        Value::Blob(b) => b.to_vec(),
        v => crate::value::text_bytes(&v.to_text()),
    };
    if bytes.len() > MAX_LENGTH / 2 {
        return Err(too_big());
    }
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in &bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    Ok(Value::text(out))
}

/// `unhex(X [, Y])`: the blob spelled by the hex digits of X, NULL if X
/// is not pairs of hex digits; characters of Y may appear between pairs.
fn f_unhex(a: &[Value]) -> Result<Value> {
    if a.iter().any(Value::is_null) {
        return Ok(Value::Null);
    }
    let x = a[0].to_text();
    let pass = a.get(1).map(Value::to_text).unwrap_or_default();
    let mut out = Vec::new();
    let mut chars = x.chars();
    while let Some(c) = chars.next() {
        let Some(hi) = c.to_digit(16) else {
            if pass.contains(c) {
                continue;
            }
            return Ok(Value::Null);
        };
        let Some(lo) = chars.next().and_then(|c| c.to_digit(16)) else {
            return Ok(Value::Null);
        };
        out.push((hi * 16 + lo) as u8);
    }
    Ok(Value::Blob(out.into()))
}

fn f_quote(a: &[Value]) -> Result<Value> {
    let grows = match &a[0] {
        Value::Blob(b) => b.len() as u64 * 2 + 3,
        Value::Text(s) => s.len() as u64 + s.matches('\'').count() as u64 + 2,
        _ => 0,
    };
    if grows > MAX_LENGTH as u64 {
        return Err(too_big());
    }
    Ok(Value::text(match &a[0] {
        Value::Null => "NULL".to_string(),
        Value::Int(i) => i.to_string(),
        Value::Real(r) => quote_real(*r),
        Value::Text(s) => format!("'{}'", s.replace('\'', "''")),
        Value::Blob(_) => match f_hex(a)? {
            Value::Text(h) => format!("X'{h}'"),
            _ => unreachable!("hex() always gives text"),
        },
    }))
}

/// A real as `quote()` writes it: `%!.15g` when that reads back as the
/// same number, else `%!.20e` (all the digits SQLite decodes).
fn quote_real(r: f64) -> String {
    let short = fmt_real(r);
    if !r.is_finite() || r == 0.0 || crate::fp::atof(&short) == r {
        return short;
    }
    let (mut d, exp) = crate::fp::decode(r.abs());
    while d.len() > 2 && *d.last().unwrap() == 0 {
        d.pop();
    }
    let mut out = String::new();
    if r < 0.0 {
        out.push('-');
    }
    out.push(char::from(b'0' + d[0]));
    out.push('.');
    d[1..].iter().for_each(|x| out.push(char::from(b'0' + x)));
    out.push_str(&format!(
        "e{}{:02}",
        if exp < 0 { '-' } else { '+' },
        exp.abs()
    ));
    out
}

/// Scalar min() and max(). On ties SQLite's minmaxFunc keeps the later
/// argument for min() and the earlier one for max(), which shows when equal
/// values differ in type (`min(3.0, 3)` is 3) or in case under NOCASE.
fn extreme(a: &[Value], want: Ordering, coll: Collation) -> Result<Value> {
    if a.iter().any(|v| v.is_null()) {
        return Ok(Value::Null);
    }
    let mut best = &a[0];
    for v in &a[1..] {
        let c = v.compare(best, coll);
        if c == want || (want == Ordering::Less && c == Ordering::Equal) {
            best = v;
        }
    }
    Ok(best.clone())
}

fn f_min(a: &[Value]) -> Result<Value> {
    extreme(a, Ordering::Less, Collation::Binary)
}

fn f_max(a: &[Value]) -> Result<Value> {
    extreme(a, Ordering::Greater, Collation::Binary)
}

fn f_min_nocase(a: &[Value]) -> Result<Value> {
    extreme(a, Ordering::Less, Collation::NoCase)
}

fn f_max_nocase(a: &[Value]) -> Result<Value> {
    extreme(a, Ordering::Greater, Collation::NoCase)
}

fn f_nullif_nocase(a: &[Value]) -> Result<Value> {
    nullif_in(a, Collation::NoCase)
}

fn f_min_rtrim(a: &[Value]) -> Result<Value> {
    extreme(a, Ordering::Less, Collation::RTrim)
}

fn f_max_rtrim(a: &[Value]) -> Result<Value> {
    extreme(a, Ordering::Greater, Collation::RTrim)
}

fn f_nullif_rtrim(a: &[Value]) -> Result<Value> {
    nullif_in(a, Collation::RTrim)
}

/// The functions that compare their arguments with a collating sequence
/// (SQLite's SQLITE_FUNC_NEEDCOLL: min, max and nullif). Given the
/// collation of the first argument that has one, returns the variant that
/// compares with it; `None` keeps the BINARY implementation.
pub fn collated_scalar(name: &str, coll: Collation) -> Option<ScalarFn> {
    let f: ScalarFn = match (name, coll) {
        (_, Collation::Binary) => return None,
        ("min", Collation::NoCase) => f_min_nocase,
        ("max", Collation::NoCase) => f_max_nocase,
        ("nullif", Collation::NoCase) => f_nullif_nocase,
        ("min", Collation::RTrim) => f_min_rtrim,
        ("max", Collation::RTrim) => f_max_rtrim,
        ("nullif", Collation::RTrim) => f_nullif_rtrim,
        _ => return None,
    };
    Some(f)
}

thread_local! {
    static RNG: Cell<u64> = const { Cell::new(0x2545_f491_4f6c_dd1d) };
}

fn f_random(_: &[Value]) -> Result<Value> {
    Ok(Value::Int(RNG.with(|s| {
        let mut x = s.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.set(x);
        x as i64
    })))
}

fn f_randomblob(a: &[Value]) -> Result<Value> {
    let n = a[0].to_int().clamp(1, 1_000_000_000) as usize;
    let mut out = Vec::with_capacity(n + 8);
    while out.len() < n {
        if let Value::Int(x) = f_random(&[])? {
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
    out.truncate(n);
    Ok(Value::blob(out))
}

/// Per-connection counters behind changes(), total_changes() and
/// last_insert_rowid(). The database sets them as statements run.
#[derive(Clone, Copy, Default)]
pub struct ConnCounters {
    pub changes: i64,
    pub total_changes: i64,
    pub last_insert_rowid: i64,
}

thread_local! {
    static COUNTERS: Cell<ConnCounters> = const {
        Cell::new(ConnCounters { changes: 0, total_changes: 0, last_insert_rowid: 0 })
    };
}

pub fn set_counters(c: ConnCounters) {
    COUNTERS.with(|x| x.set(c));
}

pub fn counters() -> ConnCounters {
    COUNTERS.with(|x| x.get())
}

fn f_changes(_: &[Value]) -> Result<Value> {
    Ok(Value::Int(counters().changes))
}

fn f_total_changes(_: &[Value]) -> Result<Value> {
    Ok(Value::Int(counters().total_changes))
}

fn f_last_insert_rowid(_: &[Value]) -> Result<Value> {
    Ok(Value::Int(counters().last_insert_rowid))
}

/// `RAISE(kind, message)`: fail the statement in the way `kind` says (the
/// statement runner in `write` handles each kind).
fn f_raise(a: &[Value]) -> Result<Value> {
    use crate::error::RaiseKind;
    let kind = match a[0].to_text().as_str() {
        "IGNORE" => RaiseKind::Ignore,
        "ROLLBACK" => RaiseKind::Rollback,
        "FAIL" => RaiseKind::Fail,
        _ => RaiseKind::Abort,
    };
    Err(Error::Raise(kind, a[1].to_text()))
}

fn f_zeroblob(a: &[Value]) -> Result<Value> {
    let n = a[0].to_int().max(0);
    if n > 1_000_000_000 {
        return Err(Error::Runtime("string or blob too big".into()));
    }
    Ok(Value::blob(vec![0u8; n as usize]))
}

fn f_char(a: &[Value]) -> Result<Value> {
    Ok(Value::text(
        a.iter()
            .map(|v| {
                u32::try_from(v.to_int())
                    .ok()
                    .and_then(char::from_u32)
                    .unwrap_or('\u{fffd}')
            })
            .collect::<String>(),
    ))
}

fn f_unicode(a: &[Value]) -> Result<Value> {
    Ok(match &a[0] {
        Value::Null => Value::Null,
        v => match text_arg(v).chars().next() {
            Some(c) => Value::Int(c as i64),
            None => Value::Null,
        },
    })
}

/// Like the reference sqlite3 (built with SQLITE_LIKE_DOESNT_MATCH_BLOBS,
/// as Debian and Ubuntu builds are), LIKE and GLOB never match a BLOB, on
/// either side; this is decided before NULLs or the escape are looked at.
pub fn like_blob(a: &Value, b: &Value) -> bool {
    matches!(a, Value::Blob(_)) || matches!(b, Value::Blob(_))
}

fn f_like(a: &[Value]) -> Result<Value> {
    // like(pattern, string [, escape])
    if like_blob(&a[0], &a[1]) {
        return Ok(Value::Int(0));
    }
    // SQLite checks the escape before looking for NULLs.
    let esc = match a.get(2) {
        Some(Value::Null) => return Ok(Value::Null),
        Some(v) => escape_char(v)?,
        None => None,
    };
    if a[0].is_null() || a[1].is_null() {
        return Ok(Value::Null);
    }
    Ok(Value::Int(
        like(&text_arg(&a[0]), &text_arg(&a[1]), esc) as i64
    ))
}

/// SQLite's `soundex()`: a letter and three digits, `?000` without letters.
fn f_soundex(a: &[Value]) -> Result<Value> {
    const CODE: &[u8; 26] = b"01230120022455012623010202";
    let text = if a[0].is_null() {
        String::new()
    } else {
        text_arg(&a[0])
    };
    let b = text.as_bytes();
    let code = |c: u8| {
        let c = (c & 0x7f).to_ascii_uppercase();
        if c.is_ascii_uppercase() {
            CODE[(c - b'A') as usize] - b'0'
        } else {
            0
        }
    };
    let Some(mut i) = b.iter().position(|c| c.is_ascii_alphabetic()) else {
        return Ok(Value::text("?000"));
    };
    let mut out = vec![b[i].to_ascii_uppercase()];
    let mut prev = code(b[i]);
    while out.len() < 4 && i < b.len() {
        let c = code(b[i]);
        if c > 0 {
            if c != prev {
                prev = c;
                out.push(b'0' + c);
            }
        } else {
            prev = 0;
        }
        i += 1;
    }
    out.resize(4, b'0');
    Ok(Value::text(
        out.iter().map(|&c| char::from(c)).collect::<String>(),
    ))
}

fn f_glob(a: &[Value]) -> Result<Value> {
    if like_blob(&a[0], &a[1]) {
        return Ok(Value::Int(0));
    }
    if a[0].is_null() || a[1].is_null() {
        return Ok(Value::Null);
    }
    Ok(Value::Int(glob(&text_arg(&a[0]), &text_arg(&a[1])) as i64))
}

fn f_sign(a: &[Value]) -> Result<Value> {
    Ok(match a[0].clone().apply_numeric_for_compare() {
        Value::Int(i) => Value::Int(i.signum()),
        Value::Real(r) => Value::Int(if r > 0.0 {
            1
        } else if r < 0.0 {
            -1
        } else {
            0
        }),
        _ => Value::Null,
    })
}

fn f_concat(a: &[Value]) -> Result<Value> {
    if a.iter().map(|v| value_len(v).max(24) as u64).sum::<u64>() > MAX_LENGTH as u64
        && a.iter().map(|v| v.to_text().len() as u64).sum::<u64>() > MAX_LENGTH as u64
    {
        return Err(too_big());
    }
    Ok(Value::text(
        a.iter().map(|v| v.to_text()).collect::<String>(),
    ))
}

fn f_concat_ws(a: &[Value]) -> Result<Value> {
    if a[0].is_null() {
        return Ok(Value::Null);
    }
    let sep = text_arg(&a[0]);
    // SQLite leaves out empty strings as well as NULLs.
    let parts: Vec<String> = a[1..]
        .iter()
        .filter(|v| !v.is_null())
        .map(|v| v.to_text())
        .filter(|t| !t.is_empty())
        .collect();
    let total = parts.iter().map(|p| p.len() as u64).sum::<u64>()
        + sep.len() as u64 * parts.len().saturating_sub(1) as u64;
    if total > MAX_LENGTH as u64 {
        return Err(too_big());
    }
    Ok(Value::text(parts.join(&sep)))
}

fn f_version(_: &[Value]) -> Result<Value> {
    Ok(Value::text(concat!(
        "littlesql ",
        env!("CARGO_PKG_VERSION")
    )))
}

fn math1(a: &[Value], f: fn(f64) -> f64) -> Result<Value> {
    Ok(match num_arg(&a[0]) {
        Some(x) => finite(f(x)),
        None => Value::Null,
    })
}

/// A math function's argument: a number, or text that reads as one
/// (SQLite's sqlite3_value_numeric_type); anything else gives NULL.
fn num_arg(v: &Value) -> Option<f64> {
    match numeric_type(v) {
        Value::Int(i) => Some(i as f64),
        Value::Real(r) => Some(r),
        _ => None,
    }
}

/// SQLite's sqlite3_value_numeric_type(): text that reads wholly as a
/// number becomes an integer when written as one, else a real.
fn numeric_type(v: &Value) -> Value {
    match v {
        Value::Text(s) => match v.clone().apply_numeric_for_compare() {
            Value::Int(i) => {
                let t = s.trim_matches(|c: char| c.is_ascii_whitespace());
                let t = t.strip_prefix(['+', '-']).unwrap_or(t);
                if !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit()) {
                    Value::Int(i)
                } else {
                    Value::Real(i as f64)
                }
            }
            other => other,
        },
        other => other.clone(),
    }
}

fn finite(r: f64) -> Value {
    if r.is_nan() {
        Value::Null
    } else {
        Value::Real(r)
    }
}

fn int_preserving(a: &[Value], f: fn(f64) -> f64) -> Result<Value> {
    Ok(match numeric_type(&a[0]) {
        Value::Int(i) => Value::Int(i),
        Value::Real(r) => Value::Real(f(r)),
        _ => Value::Null,
    })
}

fn f_ceil(a: &[Value]) -> Result<Value> {
    int_preserving(a, f64::ceil)
}

fn f_floor(a: &[Value]) -> Result<Value> {
    int_preserving(a, f64::floor)
}

fn f_trunc(a: &[Value]) -> Result<Value> {
    int_preserving(a, f64::trunc)
}

fn f_sqrt(a: &[Value]) -> Result<Value> {
    math1(a, f64::sqrt)
}

fn f_exp(a: &[Value]) -> Result<Value> {
    math1(a, f64::exp)
}

fn f_ln(a: &[Value]) -> Result<Value> {
    math1(a, |x| if x > 0.0 { x.ln() } else { f64::NAN })
}

fn f_log10(a: &[Value]) -> Result<Value> {
    math1(a, |x| if x > 0.0 { x.log10() } else { f64::NAN })
}

fn f_log2(a: &[Value]) -> Result<Value> {
    math1(a, |x| if x > 0.0 { x.log2() } else { f64::NAN })
}

fn f_log(a: &[Value]) -> Result<Value> {
    if a.len() == 1 {
        return f_log10(a);
    }
    // As in SQLite: only the base must be numeric; X is read as a number
    // from its prefix, and a base of 1 or less gives NULL.
    let Some(b) = num_arg(&a[0]) else {
        return Ok(Value::Null);
    };
    if a[1].is_null() || b <= 0.0 || b.ln() <= 0.0 {
        return Ok(Value::Null);
    }
    let x = a[1].to_real();
    if x <= 0.0 {
        return Ok(Value::Null);
    }
    Ok(finite(x.ln() / b.ln()))
}

fn f_pow(a: &[Value]) -> Result<Value> {
    let (Some(x), Some(y)) = (num_arg(&a[0]), num_arg(&a[1])) else {
        return Ok(Value::Null);
    };
    Ok(finite(x.powf(y)))
}

fn f_mod(a: &[Value]) -> Result<Value> {
    let (Some(x), Some(y)) = (num_arg(&a[0]), num_arg(&a[1])) else {
        return Ok(Value::Null);
    };
    if y == 0.0 {
        return Ok(Value::Null);
    }
    Ok(finite(x % y))
}

fn f_pi(_: &[Value]) -> Result<Value> {
    Ok(Value::Real(std::f64::consts::PI))
}

fn f_sin(a: &[Value]) -> Result<Value> {
    math1(a, f64::sin)
}

fn f_cos(a: &[Value]) -> Result<Value> {
    math1(a, f64::cos)
}

fn f_tan(a: &[Value]) -> Result<Value> {
    math1(a, f64::tan)
}

fn f_asin(a: &[Value]) -> Result<Value> {
    math1(a, f64::asin)
}

fn f_acos(a: &[Value]) -> Result<Value> {
    math1(a, f64::acos)
}

fn f_atan(a: &[Value]) -> Result<Value> {
    math1(a, f64::atan)
}

fn f_atan2(a: &[Value]) -> Result<Value> {
    let (Some(y), Some(x)) = (num_arg(&a[0]), num_arg(&a[1])) else {
        return Ok(Value::Null);
    };
    Ok(finite(y.atan2(x)))
}

fn f_degrees(a: &[Value]) -> Result<Value> {
    math1(a, f64::to_degrees)
}

fn f_radians(a: &[Value]) -> Result<Value> {
    math1(a, f64::to_radians)
}

/// A subset of SQLite's printf: `%d %i %u %s %f %e %g %x %X %o %c %q %Q %%`
/// with the `-`, `0`, `+` and space flags, a width and a precision.
fn f_printf(a: &[Value]) -> Result<Value> {
    if a[0].is_null() {
        return Ok(Value::Null);
    }
    let fmt: Vec<char> = text_arg(&a[0]).chars().collect();
    let mut out = String::new();
    let mut arg = 1;
    let mut i = 0;
    let null = Value::Null;
    // SQLite returns NULL when it never wrote anything: no text and no
    // finished conversion (an empty format, or one that stops at once).
    let mut wrote = false;
    while i < fmt.len() {
        if fmt[i] != '%' {
            out.push(fmt[i]);
            wrote = true;
            i += 1;
            continue;
        }
        i += 1;
        if i == fmt.len() {
            out.push('%');
            wrote = true;
            break;
        }
        let (mut left, mut zero, mut plus, mut space) = (false, false, false, false);
        let (mut alt, mut bang) = (false, false);
        while i < fmt.len() && "-0+ #,!".contains(fmt[i]) {
            match fmt[i] {
                '-' => left = true,
                '0' => zero = true,
                '+' => plus = true,
                ' ' => space = true,
                '#' => alt = true,
                '!' => bang = true,
                _ => {}
            }
            i += 1;
        }
        let mut width = 0usize;
        if i < fmt.len() && fmt[i] == '*' {
            // Width from the next argument; negative means left-aligned.
            let w = a.get(arg).map_or(0, |v| v.to_int());
            arg += 1;
            if w < 0 {
                left = true;
            }
            width = (w.unsigned_abs() as usize).min(100_000);
            i += 1;
        }
        while i < fmt.len() && fmt[i].is_ascii_digit() {
            width = (width * 10 + fmt[i] as usize - '0' as usize).min(100_000);
            i += 1;
        }
        let mut prec: Option<usize> = None;
        if i < fmt.len() && fmt[i] == '.' {
            i += 1;
            let mut p = 0usize;
            if i < fmt.len() && fmt[i] == '*' {
                let v = a.get(arg).map_or(0, |v| v.to_int());
                arg += 1;
                i += 1;
                p = v.clamp(0, 100_000) as usize;
            }
            while i < fmt.len() && fmt[i].is_ascii_digit() {
                p = (p * 10 + fmt[i] as usize - '0' as usize).min(100_000);
                i += 1;
            }
            prec = Some(p);
        }
        while i < fmt.len() && (fmt[i] == 'l' || fmt[i] == 'h') {
            i += 1;
        }
        let Some(&conv) = fmt.get(i) else { break };
        i += 1;
        if conv == '%' {
            out.push('%');
            wrote = true;
            continue;
        }
        let v = a.get(arg).unwrap_or(&null);
        arg += 1;
        let sign = |neg: bool| {
            if neg {
                "-"
            } else if plus {
                "+"
            } else if space {
                " "
            } else {
                ""
            }
        };
        let body = match conv {
            'd' | 'i' | 'u' => {
                let n = v.to_int();
                format!("{}{}", sign(n < 0), n.unsigned_abs())
            }
            'f' | 'e' | 'E' | 'g' | 'G' => {
                let r = v.to_real();
                let body = if zero && r.is_infinite() {
                    // With the 0 flag SQLite prints an infinity as the
                    // digit 9 followed by 999 zeros (sqlite3_str_vappendf).
                    fmt_digits(vec![9], 1000, false, conv, prec.unwrap_or(6), bang, alt)
                } else {
                    fmt_float(r.abs(), conv, prec.unwrap_or(6), bang, alt)
                };
                format!("{}{}", sign(r < 0.0), body)
            }
            'x' | 'X' | 'o' => {
                let n = v.to_int();
                let digits = match conv {
                    'x' => format!("{n:x}"),
                    'X' => format!("{n:X}"),
                    _ => format!("{n:o}"),
                };
                let prefix = match conv {
                    _ if !alt || n == 0 => "",
                    'x' => "0x",
                    'X' => "0X",
                    _ => "0",
                };
                format!("{prefix}{digits}")
            }
            // SQLite repeats the character `precision` times. An empty
            // argument gives its terminating NUL byte.
            'c' => text_arg(v)
                .chars()
                .next()
                .unwrap_or('\0')
                .to_string()
                .repeat(prec.unwrap_or(1).max(1)),
            's' | 'z' => {
                let s = text_arg(v);
                match prec {
                    Some(p) => s.chars().take(p).collect(),
                    None => s,
                }
            }
            // %q and %w print a NULL argument as "(NULL)".
            'q' | 'w' if v.is_null() => "(NULL)".into(),
            'q' => text_arg(v).replace('\'', "''"),
            'w' => text_arg(v).replace('"', "\"\""),
            'Q' => {
                if v.is_null() {
                    "NULL".into()
                } else {
                    format!("'{}'", text_arg(v).replace('\'', "''"))
                }
            }
            // SQLite stops at a conversion it does not know.
            _ => break,
        };
        let pad = width.saturating_sub(body.chars().count());
        if left {
            out.push_str(&body);
            out.push_str(&" ".repeat(pad));
        } else if zero && "dieEfgGuxXo".contains(conv) {
            let (s, digits) = match body.strip_prefix(['-', '+', ' ']) {
                Some(rest) => (&body[..1], rest),
                None => ("", body.as_str()),
            };
            out.push_str(s);
            out.push_str(&"0".repeat(pad));
            out.push_str(digits);
        } else {
            out.push_str(&" ".repeat(pad));
            out.push_str(&body);
        }
        wrote = true;
    }
    if !wrote {
        return Ok(Value::Null);
    }
    Ok(Value::text(out))
}

/// The escape character for LIKE: exactly one character.
pub fn escape_char(v: &Value) -> Result<Option<char>> {
    let s = v.to_text();
    let mut it = s.chars();
    match (it.next(), it.next()) {
        (Some(c), None) => Ok(Some(c)),
        _ => Err(Error::Runtime(
            "ESCAPE expression must be a single character".into(),
        )),
    }
}

/// SQL LIKE: `%` matches any run, `_` one character; ASCII case-insensitive.
pub fn like(pattern: &str, s: &str, esc: Option<char>) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = s.chars().collect();
    like_at(&p, &s, esc)
}

fn like_at(p: &[char], s: &[char], esc: Option<char>) -> bool {
    let (mut pi, mut si) = (0, 0);
    while pi < p.len() {
        let c = p[pi];
        if Some(c) == esc {
            // An escape with nothing after it matches nothing.
            if pi + 1 >= p.len() || si >= s.len() || s[si] != p[pi + 1] {
                return false;
            }
            pi += 2;
            si += 1;
        } else if c == '%' {
            while pi < p.len() && (p[pi] == '%' || p[pi] == '_') {
                if p[pi] == '_' {
                    if si >= s.len() {
                        return false;
                    }
                    si += 1;
                }
                pi += 1;
            }
            if pi == p.len() {
                return true;
            }
            return (si..=s.len()).any(|k| like_at(&p[pi..], &s[k..], esc));
        } else if c == '_' {
            if si >= s.len() {
                return false;
            }
            pi += 1;
            si += 1;
        } else {
            if si >= s.len() || !c.eq_ignore_ascii_case(&s[si]) {
                return false;
            }
            pi += 1;
            si += 1;
        }
    }
    si == s.len()
}

/// SQL GLOB: `*`, `?` and `[...]` character classes; case-sensitive.
pub fn glob(pattern: &str, s: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = s.chars().collect();
    glob_at(&p, &s)
}

fn glob_at(p: &[char], s: &[char]) -> bool {
    let (mut pi, mut si) = (0, 0);
    while pi < p.len() {
        match p[pi] {
            '*' => {
                while pi < p.len() && p[pi] == '*' {
                    pi += 1;
                }
                if pi == p.len() {
                    return true;
                }
                return (si..=s.len()).any(|k| glob_at(&p[pi..], &s[k..]));
            }
            '?' => {
                if si >= s.len() {
                    return false;
                }
                pi += 1;
                si += 1;
            }
            '[' => {
                if si >= s.len() {
                    return false;
                }
                let c = s[si];
                let mut j = pi + 1;
                let invert = j < p.len() && p[j] == '^';
                if invert {
                    j += 1;
                }
                let mut matched = false;
                let mut first = true;
                while j < p.len() && (p[j] != ']' || first) {
                    first = false;
                    if j + 2 < p.len() && p[j + 1] == '-' && p[j + 2] != ']' {
                        if p[j] <= c && c <= p[j + 2] {
                            matched = true;
                        }
                        j += 3;
                    } else {
                        if p[j] == c {
                            matched = true;
                        }
                        j += 1;
                    }
                }
                if j >= p.len() || matched == invert {
                    return false;
                }
                pi = j + 1;
                si += 1;
            }
            c => {
                if si >= s.len() || s[si] != c {
                    return false;
                }
                pi += 1;
                si += 1;
            }
        }
    }
    si == s.len()
}

// ------------------------------------------------------------------ aggregates

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggFunc {
    CountStar,
    Count,
    Sum,
    Total,
    Avg,
    Min,
    Max,
    GroupConcat,
    JsonGroupArray,
    JsonGroupObject,
}

/// Look up an aggregate function by name and argument count.
pub fn lookup_agg(name: &str, nargs: usize, star: bool) -> Option<AggFunc> {
    Some(match (name, nargs) {
        ("count", 0) if star => AggFunc::CountStar,
        ("count", 0) => AggFunc::CountStar,
        ("count", 1) => AggFunc::Count,
        ("sum", 1) => AggFunc::Sum,
        ("total", 1) => AggFunc::Total,
        ("avg", 1) => AggFunc::Avg,
        ("min", 1) => AggFunc::Min,
        ("max", 1) => AggFunc::Max,
        ("group_concat", 1 | 2) | ("string_agg", 2) => AggFunc::GroupConcat,
        ("json_group_array", 1) => AggFunc::JsonGroupArray,
        ("json_group_object", 2) => AggFunc::JsonGroupObject,
        _ => return None,
    })
}

/// Kahan–Babuska–Neumaier compensated summation, as SQLite 3.44+ uses for
/// `sum()`, `total()` and `avg()`.
#[derive(Clone, Debug, Default)]
struct Kbn {
    sum: f64,
    err: f64,
}

impl Kbn {
    fn add(&mut self, r: f64) {
        let s = self.sum;
        let t = s + r;
        if s.abs() > r.abs() {
            self.err += (s - t) + r;
        } else {
            self.err += (r - t) + s;
        }
        self.sum = t;
    }

    fn add_int(&mut self, i: i64) {
        if i <= -4503599627370496 || i >= 4503599627370496 {
            let small = i % 16384;
            self.add((i - small) as f64);
            self.add(small as f64);
        } else {
            self.add(i as f64);
        }
    }

    /// The sum as sqlite3 3.45.1's sumFinalize computes it: the error term
    /// is dropped only when it is NaN. If the sum itself overflowed
    /// (`1e308 + 1e308`), the error term is -Inf and the result NaN, which
    /// SQLite reports as NULL.
    fn value(&self) -> f64 {
        if self.err.is_nan() {
            self.sum
        } else {
            self.sum + self.err
        }
    }
}

/// Running state of one aggregate call for one group.
#[derive(Clone, Debug)]
pub struct AggState {
    func: AggFunc,
    count: i64,
    isum: i64,
    kbn: Kbn,
    approx: bool,
    overflow: bool,
    best: Option<Value>,
    text: Option<String>,
    /// group_concat's result passed [`MAX_LENGTH`]: it stops growing and
    /// `finish` fails, as SQLite does.
    too_long: bool,
    distinct: Option<HashSet<Vec<u8>>>,
    coll: Collation,
}

impl AggState {
    pub fn new(func: AggFunc, distinct: bool, coll: Collation) -> AggState {
        AggState {
            func,
            count: 0,
            isum: 0,
            kbn: Kbn::default(),
            approx: false,
            overflow: false,
            best: None,
            text: None,
            too_long: false,
            distinct: if distinct { Some(HashSet::new()) } else { None },
            coll,
        }
    }

    /// Feed one row. Returns true when a min/max aggregate found a new
    /// extreme (the caller then remembers that row for bare columns).
    /// Whether a min()/max() has taken a value yet.
    pub fn has_best(&self) -> bool {
        self.best.is_some()
    }

    /// group_concat's result passed [`MAX_LENGTH`]: the statement fails now,
    /// without reading the rest of its rows.
    pub fn too_long(&self) -> bool {
        self.too_long
    }

    pub fn step(&mut self, args: &[Value]) -> bool {
        if self.func == AggFunc::CountStar {
            self.count += 1;
            return false;
        }
        if matches!(
            self.func,
            AggFunc::JsonGroupArray | AggFunc::JsonGroupObject
        ) {
            // NULLs are kept (as JSON null); errors surface at finish.
            let mut item = String::new();
            if self.func == AggFunc::JsonGroupObject {
                crate::json::write(&crate::json::text(&args[0].to_text()), &mut item);
                item.push(':');
            }
            let last = args.last().unwrap();
            match crate::json::from_sql(last) {
                Ok(j) => crate::json::write(&j, &mut item),
                Err(_) => self.overflow = true,
            }
            let have = self.text.as_ref().map_or(0, |t| t.len() + 1);
            if self.too_long || have + item.len() + 2 > MAX_LENGTH {
                self.too_long = true;
                self.text = None;
                return false;
            }
            let t = self.text.get_or_insert_with(String::new);
            if self.count > 0 {
                t.push(',');
            }
            t.push_str(&item);
            self.count += 1;
            return false;
        }
        let v = &args[0];
        if v.is_null() {
            return false;
        }
        if let Some(seen) = &mut self.distinct {
            let mut key = Vec::new();
            hash_key(v, self.coll, &mut key);
            if !seen.insert(key) {
                return false;
            }
        }
        self.count += 1;
        match self.func {
            AggFunc::Sum | AggFunc::Total | AggFunc::Avg => {
                // sqlite3_value_numeric_type(): text written as a real
                // ('3.0', '1e3') adds as a real, so sum() returns a real.
                match numeric_type(v) {
                    Value::Int(i) => {
                        if !self.approx {
                            match self.isum.checked_add(i) {
                                Some(s) => self.isum = s,
                                None => {
                                    self.overflow = true;
                                    self.approx = true;
                                    self.kbn = Kbn::default();
                                    self.kbn.add_int(self.isum);
                                    self.kbn.add_int(i);
                                }
                            }
                        } else {
                            self.kbn.add_int(i);
                        }
                    }
                    other => {
                        if !self.approx {
                            self.approx = true;
                            self.kbn = Kbn::default();
                            self.kbn.add_int(self.isum);
                        }
                        self.kbn.add(other.to_real());
                    }
                }
            }
            AggFunc::Min | AggFunc::Max => {
                let want = if self.func == AggFunc::Min {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
                let better = match &self.best {
                    None => true,
                    Some(b) => v.compare(b, self.coll) == want,
                };
                if better {
                    self.best = Some(v.clone());
                    return true;
                }
            }
            AggFunc::GroupConcat => {
                let sep = match args.get(1) {
                    Some(Value::Null) => String::new(),
                    Some(s) => s.to_text(),
                    None => ",".to_string(),
                };
                let v = v.to_text();
                let have = self.text.as_ref().map_or(0, |t| t.len() + sep.len());
                if self.too_long || have + v.len() > MAX_LENGTH {
                    self.too_long = true;
                    self.text = None;
                    return false;
                }
                match &mut self.text {
                    Some(t) => {
                        t.push_str(&sep);
                        t.push_str(&v);
                    }
                    None => self.text = Some(v),
                }
            }
            AggFunc::Count
            | AggFunc::CountStar
            | AggFunc::JsonGroupArray
            | AggFunc::JsonGroupObject => {}
        }
        false
    }

    pub fn finish(&self) -> Result<Value> {
        if self.too_long {
            return Err(too_big());
        }
        Ok(match self.func {
            AggFunc::JsonGroupArray | AggFunc::JsonGroupObject => {
                if self.overflow {
                    return Err(Error::Runtime("malformed JSON".into()));
                }
                let body = self.text.as_deref().unwrap_or("");
                Value::text(if self.func == AggFunc::JsonGroupArray {
                    format!("[{body}]")
                } else {
                    format!("{{{body}}}")
                })
            }
            AggFunc::Count | AggFunc::CountStar => Value::Int(self.count),
            AggFunc::Sum => {
                if self.count == 0 {
                    Value::Null
                } else if self.approx {
                    if self.overflow {
                        return Err(Error::Runtime("integer overflow".into()));
                    }
                    finite(self.kbn.value())
                } else {
                    Value::Int(self.isum)
                }
            }
            AggFunc::Total => finite(if self.approx {
                self.kbn.value()
            } else {
                self.isum as f64
            }),
            AggFunc::Avg => {
                if self.count == 0 {
                    Value::Null
                } else {
                    let s = if self.approx {
                        self.kbn.value()
                    } else {
                        self.isum as f64
                    };
                    finite(s / self.count as f64)
                }
            }
            AggFunc::Min | AggFunc::Max => self.best.clone().unwrap_or(Value::Null),
            AggFunc::GroupConcat => self.text.as_ref().map(Value::text).unwrap_or(Value::Null),
        })
    }
}

/// `CAST(real AS INTEGER)` re-exported for the executor.
pub fn cast_real_to_int(r: f64) -> i64 {
    real_to_int(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_and_glob() {
        assert!(like("a%c", "ABBBC", None));
        assert!(like("_b%", "abc", None));
        assert!(!like("a_c", "abbc", None));
        assert!(like("10!%", "10%", Some('!')));
        assert!(!like("10!%", "100", Some('!')));
        assert!(like("%", "", None));
        assert!(glob("a*c", "abbbc"));
        assert!(!glob("a*c", "ABC"));
        assert!(glob("[a-c]?[^x]", "bzz"));
        assert!(!glob("[a-c]?[^x]", "bzx"));
    }

    #[test]
    fn substr_matches_sqlite() {
        let s = |a: &[Value]| f_substr(a).unwrap().to_text();
        let h = Value::text("hello");
        assert_eq!(s(&[h.clone(), Value::Int(2), Value::Int(3)]), "ell");
        assert_eq!(s(&[h.clone(), Value::Int(-3)]), "llo");
        assert_eq!(s(&[h.clone(), Value::Int(0), Value::Int(2)]), "h");
        assert_eq!(s(&[h.clone(), Value::Int(3), Value::Int(-2)]), "he");
        assert_eq!(s(&[h, Value::Int(10)]), "");
    }

    #[test]
    fn sum_semantics() {
        let mut s = AggState::new(AggFunc::Sum, false, Collation::Binary);
        assert!(s.finish().unwrap().is_null());
        s.step(&[Value::Int(1)]);
        s.step(&[Value::Null]);
        s.step(&[Value::Int(2)]);
        assert!(matches!(s.finish().unwrap(), Value::Int(3)));
        s.step(&[Value::Real(0.5)]);
        assert!(matches!(s.finish().unwrap(), Value::Real(r) if r == 3.5));
        let mut o = AggState::new(AggFunc::Sum, false, Collation::Binary);
        o.step(&[Value::Int(i64::MAX)]);
        o.step(&[Value::Int(1)]);
        assert!(o.finish().is_err());
    }

    #[test]
    fn printf_subset() {
        let p = |a: &[Value]| f_printf(a).unwrap().to_text();
        assert_eq!(
            p(&[
                Value::text("%05d|%-4s|%.2f|%x"),
                Value::Int(42),
                Value::text("ab"),
                Value::Real(2.5),
                Value::Int(255)
            ]),
            "00042|ab  |2.50|ff"
        );
    }

    #[test]
    fn float_formatting_matches_sqlite() {
        let f = |x: f64, c: char, p: usize| fmt_float(x, c, p, false, false);
        assert_eq!(f(2.25, 'f', 1), "2.3");
        assert_eq!(f(1.005, 'f', 2), "1.00");
        assert_eq!(f(0.06, 'f', 1), "0.1");
        assert_eq!(f(0.04, 'f', 0), "0");
        assert_eq!(f(9.9999, 'f', 2), "10.00");
        assert_eq!(f(9223372036854775808.0, 'f', 1), "9223372036854776000.0");
        assert_eq!(f(12345.678, 'e', 6), "1.234568e+04");
        assert_eq!(f(1e20, 'g', 6), "1e+20");
        assert_eq!(f(0.0001, 'g', 6), "0.0001");
        assert_eq!(f(0.00001234, 'g', 6), "1.234e-05");
        assert_eq!(f(123456.0, 'g', 6), "123456");
        assert_eq!(f(1234567.0, 'g', 6), "1.23457e+06");
        let r = |x: f64, n: i64| f_round(&[Value::Real(x), Value::Int(n)]).unwrap();
        assert_eq!(r(-2.25, 1), Value::Real(-2.3));
        assert_eq!(r(2.675, 2), Value::Real(2.67));
        assert_eq!(r(0.125, 2), Value::Real(0.13));
    }
}
