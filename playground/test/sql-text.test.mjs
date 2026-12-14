import { test } from "node:test";
import assert from "node:assert/strict";
import {
  statementRanges, statementAt, toggleComment, indentLines, findWord, lineCol, unclosedBrackets, isReadOnly,
} from "../lib/sql-text.js";

const pieces = (sql) => statementRanges(sql).map((r) => sql.slice(r.start, r.end));

test("statementRanges splits at semicolons outside quotes and comments", () => {
  assert.deepEqual(pieces("SELECT 1; SELECT 2;"), ["SELECT 1;", "SELECT 2;"]);
  assert.deepEqual(pieces("SELECT 'a;b'; SELECT \"c;d\""), ["SELECT 'a;b';", 'SELECT "c;d"']);
  assert.equal(pieces("-- one; two\nSELECT 1; /* x; y */ SELECT 2").length, 2);
  assert.deepEqual(pieces("  \n-- only a comment\n"), []);
  assert.deepEqual(pieces(""), []);
});

test("statementRanges keeps a trigger body in one statement", () => {
  const sql = "CREATE TRIGGER t AFTER INSERT ON a BEGIN UPDATE b SET n = n + 1; INSERT INTO c VALUES (1); END; SELECT 1;";
  const p = pieces(sql);
  assert.equal(p.length, 2);
  assert.ok(p[0].endsWith("END;"));
  assert.equal(p[1], "SELECT 1;");
});

test("statementAt finds the statement under the cursor", () => {
  const sql = "SELECT 1;\n\nSELECT 2;\nSELECT 3";
  const at = (pos) => { const r = statementAt(sql, pos); return sql.slice(r.start, r.end); };
  assert.equal(at(0), "SELECT 1;");
  assert.equal(at(10), "SELECT 1;"); // the blank line: the one before
  assert.equal(at(14), "SELECT 2;");
  assert.equal(at(sql.length), "SELECT 3");
  assert.equal(statementAt("  ", 1), null);
});

test("toggleComment comments lines out and back in", () => {
  const text = "SELECT a,\n  b\nFROM t";
  const on = toggleComment(text, 0, text.length);
  assert.equal(on.text, "-- SELECT a,\n--   b\n-- FROM t");
  const off = toggleComment(on.text, on.start, on.end);
  assert.equal(off.text, text);
  // A caret comments just its line and stays on it.
  const one = toggleComment("SELECT 1\nSELECT 2", 12, 12);
  assert.equal(one.text, "SELECT 1\n-- SELECT 2");
  assert.equal(one.start, 15);
});

test("indentLines indents, outdents, and inserts two spaces at a caret", () => {
  assert.deepEqual(indentLines("ab", 1, 1), { text: "a  b", start: 3, end: 3 });
  const text = "a\nb\nc";
  const r = indentLines(text, 0, 3);
  assert.equal(r.text, "  a\n  b\nc");
  assert.equal(indentLines(r.text, r.start, r.end, true).text, text);
});

test("findWord matches whole words outside strings and comments", () => {
  const sql = "SELECT 'nmae' AS x, -- nmae\n nmae FROM t";
  assert.equal(findWord(sql, "nmae"), sql.lastIndexOf("nmae"));
  assert.equal(findWord("SELECT names FROM t", "name"), -1);
  assert.equal(findWord("select FROM", "from"), 7);
  assert.equal(findWord('WHERE b = "hello"', '"hello"'), 10);
  assert.equal(findWord("SELECT a; SELECT a", "a", 9), 17);
});

test("lineCol and unclosedBrackets", () => {
  assert.deepEqual(lineCol("ab\ncd", 4), { line: 2, col: 2 });
  assert.deepEqual(lineCol("", 0), { line: 1, col: 1 });
  assert.equal(unclosedBrackets("SELECT max((a)"), 1);
  assert.equal(unclosedBrackets("SELECT '(' , \"(\" -- (\n"), 0);
});

test("isReadOnly only says yes to statements that read", () => {
  assert.equal(isReadOnly("SELECT 1; WITH x AS (SELECT 2) SELECT * FROM x"), true);
  assert.equal(isReadOnly("-- the word insert in a comment\nSELECT 'delete' FROM t"), true);
  assert.equal(isReadOnly("EXPLAIN QUERY PLAN SELECT 1"), true);
  assert.equal(isReadOnly("SELECT 1; CREATE TABLE t(a)"), false);
  assert.equal(isReadOnly("WITH x AS (SELECT 1) INSERT INTO t SELECT * FROM x"), false);
  assert.equal(isReadOnly("UPDATE t SET a = 1 RETURNING *"), false);
  assert.equal(isReadOnly("PRAGMA table_info(t)"), false);
  assert.equal(isReadOnly("  "), false);
});
