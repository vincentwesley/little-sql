import { test } from "node:test";
import assert from "node:assert/strict";
import { explainError, isParseError, closest, levenshtein } from "../lib/errors.js";

const ctx = {
  tables: ["resale", "towns", "sales"],
  columns: ["id", "town", "month", "price", "flat_type", "floor_area"],
};

test("levenshtein counts a swap of two letters as one edit", () => {
  assert.equal(levenshtein("FORM", "FROM"), 1);
  assert.equal(levenshtein("price", "prcie"), 1);
  assert.equal(levenshtein("abc", "abc"), 0);
  assert.equal(levenshtein("", "abc"), 3);
});

test("closest only suggests likely typos", () => {
  assert.equal(closest("twons", ctx.tables), "towns");
  assert.equal(closest("TOWNS", ctx.tables), "towns");
  assert.equal(closest("sale", ctx.tables), "sales");
  assert.equal(closest("zzz", ctx.tables), null);
  assert.equal(closest("ab", ["xy"]), null);
});

test("a misspelled keyword gets a fix", () => {
  const e = explainError('near "FORM": syntax error', ctx);
  assert.deepEqual(e.fix, { wrong: "FORM", right: "FROM" });
  assert.equal(e.token, "FORM");
  assert.match(e.hint, /Did you mean FROM/);
});

test("a syntax error at a keyword points just before it", () => {
  const e = explainError('near "FROM": syntax error', ctx);
  assert.equal(e.fix, null);
  assert.match(e.hint, /comma after the last column/);
});

test("unknown tables and columns suggest the closest name", () => {
  assert.deepEqual(explainError("no such table: twons", ctx).fix, { wrong: "twons", right: "towns" });
  assert.match(explainError("no such table: nothing_like_it", ctx).hint, /This database has: resale, towns, sales\./);
  assert.match(explainError("no such table: t", { tables: [] }).hint, /no tables yet/);
  // A table that was just dropped is never suggested as its own fix.
  const dropped = explainError("no such table: resale", { ...ctx, tables: ["resale", "towns", "sales"] });
  assert.equal(dropped.fix, null);
  assert.doesNotMatch(dropped.hint, /Did you mean resale/);
  assert.deepEqual(explainError("no such column: prcie", ctx).fix, { wrong: "prcie", right: "price" });
  assert.deepEqual(explainError("no such column: r.prcie", ctx).fix, { wrong: "r.prcie", right: "r.price" });
});

test("a double-quoted value becomes a single-quoted string", () => {
  const e = explainError("no such column: BEDOK", { ...ctx, statement: 'SELECT * FROM sales WHERE town = "BEDOK"' });
  assert.deepEqual(e.fix, { wrong: '"BEDOK"', right: "'BEDOK'" });
  assert.equal(e.token, '"BEDOK"');
});

test("functions, brackets, constraints and limits get plain hints", () => {
  assert.deepEqual(explainError("no such function: avrg", ctx).fix, { wrong: "avrg", right: "avg" });
  assert.match(explainError("incomplete input", { statement: "SELECT max((price) FROM t" }).hint, /bracket is opened/);
  assert.match(explainError("UNIQUE constraint failed: t.b", ctx).hint, /must be unique.*Nothing in this statement was saved/);
  assert.match(explainError("NOT NULL constraint failed: t.b", ctx).hint, /cannot be NULL/);
  assert.match(explainError("interrupted: statement exceeded the row-visit limit", ctx).hint, /WHERE or LIMIT/);
  assert.match(explainError("table t has 3 columns but 1 values were supplied", ctx).hint, /INSERT INTO t\(col1, col2\)/);
  assert.match(explainError("ambiguous column name: id", ctx).hint, /t\.id/);
  assert.deepEqual(explainError("something new", ctx), { hint: "", token: null, fix: null });
});

test("isParseError tells reading errors from running errors", () => {
  assert.equal(isParseError('near "x": syntax error'), true);
  assert.equal(isParseError("incomplete input"), true);
  assert.equal(isParseError("unterminated quoted string"), true);
  assert.equal(isParseError("no such table: t"), false);
  assert.equal(isParseError(null), false);
});

test("a keyword typo read as an alias is found from the word after it", () => {
  const e = explainError('near "menu": syntax error', { ...ctx, statement: "SELECT item, price\nFORM menu\nLIMIT 3;" });
  assert.deepEqual(e.fix, { wrong: "FORM", right: "FROM" });
  assert.equal(e.token, "FORM");
  // A real alias before the token is left alone.
  assert.equal(explainError('near "x": syntax error', { statement: "SELECT a total x" }).fix, null);
});
