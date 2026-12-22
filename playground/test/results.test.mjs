import { test } from "node:test";
import assert from "node:assert/strict";
import { numericColumns, csvOf, tsvOf, compareCells, sortRows, planText, plural, duration, fileStem } from "../lib/results.js";

const r = {
  columns: ["name", "n", "note"],
  rows: [
    [["t", "b"], ["i", "10"], ["n", "NULL"]],
    [["t", 'say "hi", ok'], ["r", "2.5"], ["t", "x"]],
    [["t", "a"], ["n", "NULL"], ["t", "line\nbreak"]],
  ],
};

test("numericColumns: numbers and NULLs only", () => {
  assert.deepEqual(numericColumns(r), [false, true, false]);
});

test("csvOf quotes what needs quoting and leaves NULL empty", () => {
  assert.equal(csvOf(r), 'name,n,note\nb,10,\n"say ""hi"", ok",2.5,x\na,,"line\nbreak"\n');
  assert.ok(tsvOf(r).startsWith("name\tn\tnote\n"));
});

test("sortRows: numbers by value, NULL first, stable, and descending", () => {
  assert.deepEqual(sortRows(r.rows, 1).map((x) => x[1][1]), ["NULL", "2.5", "10"]);
  assert.deepEqual(sortRows(r.rows, 1, true).map((x) => x[1][1]), ["10", "2.5", "NULL"]);
  assert.deepEqual(sortRows(r.rows, 0).map((x) => x[0][1]), ["a", "b", 'say "hi", ok']);
  assert.ok(compareCells(["i", "9"], ["i", "10"]) < 0);
  assert.ok(compareCells(["i", "9"], ["t", "1"]) < 0);
  assert.equal(r.rows[0][0][1], "b"); // the input is not changed
});

test("planText draws the tree like SQLite", () => {
  const lines = planText([
    { depth: 0, text: "SCAN a" },
    { depth: 0, text: "SEARCH b USING INDEX ix (x=?)" },
    { depth: 1, text: "SCAN c" },
  ]).map((l) => l.text);
  assert.deepEqual(lines, ["|--SCAN a", "`--SEARCH b USING INDEX ix (x=?)", "   `--SCAN c"]);
});

test("plural, duration and fileStem", () => {
  assert.equal(plural(1, "row"), "1 row");
  assert.equal(plural(1234, "row"), "1,234 rows");
  assert.equal(plural(2, "query", "queries"), "2 queries");
  assert.equal(duration(0.42), "0.4 ms");
  assert.equal(duration(42.4), "42 ms");
  assert.equal(duration(1340), "1.3 s");
  assert.equal(fileStem("HDB resale prices"), "hdb-resale-prices");
  assert.equal(fileStem("My File.sqlite3"), "my-file");
  assert.equal(fileStem(""), "littlesql");
});
