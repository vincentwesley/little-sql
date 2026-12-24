-- fixture: shop
-- Wrong answers found by comparison fuzzing against sqlite3 3.45.1 (slt fuzz), 22 Dec 2026.
-- sum() adds text written as a real as a real.
SELECT sum('1e15'), sum('-0.0'), sum(' 3.0 '), sum('3'), total('5'), avg('2.0');
SELECT sum(x) FROM (SELECT '2.0' x UNION ALL SELECT 1);
-- Scalar min() keeps the later of equal arguments, max() the earlier.
SELECT min(3.0, 3), min(3, 3.0), max(3.0, 3), max(3, 3.0);
-- Scalar min(), max() and nullif() compare with their arguments' collation.
SELECT max('a' COLLATE NOCASE, 'B'), min('b' COLLATE NOCASE, 'A'), nullif('a' COLLATE NOCASE, 'A'), nullif('A', 'a' COLLATE NOCASE), min('a ' COLLATE RTRIM, 'a');
SELECT sku, max(title, 'apple 9'), nullif(title, upper(title)) FROM products WHERE sku <= 'SKU-003' ORDER BY sku;
-- GROUP BY shows the first row of each group.
SELECT x, y, count(*) FROM (SELECT 1 x, 'a' y UNION ALL SELECT 1.0, 'b' UNION ALL SELECT 1, 'c') GROUP BY x;
SELECT x + 0, y FROM (SELECT 2 x, 'p' y UNION ALL SELECT 2.0, 'q') GROUP BY 1;
-- With a min() or max(), bare columns come from its row, whatever else is aggregated.
SELECT y, min(x), count(*) FROM (SELECT 2 x, 'p' y UNION ALL SELECT 1, 'q' UNION ALL SELECT 3, 'r');
SELECT x, y, count(*), min(y) FROM (SELECT 0 x, 'b' y UNION ALL SELECT 0.0, 'a' UNION ALL SELECT 0, 'c') GROUP BY 1;
SELECT y, min(x), max(x) FROM (SELECT 2 x, 'p' y UNION ALL SELECT 1, 'q' UNION ALL SELECT 3, 'r');
-- A real sum that overflows is NULL in 3.45.1.
SELECT sum(x), total(x), avg(x) FROM (SELECT 1e308 x UNION ALL SELECT 1e308);
-- CAST(text AS NUMERIC) turns a real into an integer only within +/-2^51.
SELECT CAST('4e15' AS NUMERIC), CAST('2251799813685248.0' AS NUMERIC), CAST('2251799813685247.0' AS NUMERIC), CAST('-2251799813685249.0' AS NUMERIC), typeof(CAST(' 4e15 ' AS NUMERIC));
-- replace() with an empty pattern returns its first argument, even with a NULL replacement.
SELECT replace('abc', '', NULL), typeof(replace(1, '', 'x')), typeof(replace(2.5, '', 'x')), replace(NULL, '', NULL), replace('abc', 'b', NULL);
-- printf: %q and %w of NULL, %w quoting, a zero-padded infinity, %c of an empty string.
SELECT printf('%q', NULL), printf('%w', NULL), printf('%w', 'a"b'), length(printf('%05.1f', 9e999)), substr(printf('%08e', -9e999), 1, 12), printf('%c', '') || 'z';
-- The parser folds X AND 0 to 0 before names are resolved.
SELECT (nosuch AND 0), (0 AND nosuch), ((nosuch AND 0) AND other), (nosuch AND (0));
-- -2^63 as a real is the same group, DISTINCT value and UNION row as the integer.
SELECT x, count(*) FROM (SELECT -9223372036854775808 x UNION ALL SELECT -9223372036854775808.0) GROUP BY 1;
SELECT count(DISTINCT x) FROM (SELECT -9223372036854775808 x UNION ALL SELECT -9223372036854775808.0);
SELECT -9223372036854775808 UNION SELECT -9223372036854775808.0;
