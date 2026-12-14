import { test } from "node:test";
import assert from "node:assert/strict";
import { addEntry, searchHistory, parseHistory, timeAgo, stepHistory } from "../lib/history.js";

const e = (sql, db = "hdb", at = 1) => ({ sql, db, at, ok: true, rows: 1, ms: 1, error: null });

test("addEntry puts new runs first and moves repeats to the front", () => {
  let list = [];
  list = addEntry(list, e("SELECT 1", "hdb", 1));
  list = addEntry(list, e("SELECT 2", "hdb", 2));
  list = addEntry(list, e("  SELECT 1  ", "hdb", 3));
  assert.deepEqual(list.map((x) => [x.sql, x.at]), [["SELECT 1", 3], ["SELECT 2", 2]]);
  list = addEntry(list, e("SELECT 1", "school", 4)); // other database: its own entry
  assert.equal(list.length, 3);
  assert.equal(addEntry(list, e("   ")), list);
});

test("addEntry keeps at most max entries", () => {
  let list = [];
  for (let i = 0; i < 10; i++) list = addEntry(list, e(`SELECT ${i}`), 4);
  assert.deepEqual(list.map((x) => x.sql), ["SELECT 9", "SELECT 8", "SELECT 7", "SELECT 6"]);
});

test("searchHistory needs every word, any case, any order", () => {
  const list = [e("SELECT town FROM sales"), e("SELECT count(*) FROM towns")];
  assert.equal(searchHistory(list, "").length, 2);
  assert.deepEqual(searchHistory(list, "FROM sales").map((x) => x.sql), ["SELECT town FROM sales"]);
  assert.deepEqual(searchHistory(list, "towns count").map((x) => x.sql), ["SELECT count(*) FROM towns"]);
});

test("parseHistory drops anything malformed", () => {
  assert.deepEqual(parseHistory("not json"), []);
  assert.deepEqual(parseHistory('{"a":1}'), []);
  assert.deepEqual(parseHistory(null), []);
  const list = parseHistory(JSON.stringify([e("SELECT 1"), { sql: "", db: "x", at: 1 }, { sql: "SELECT 2" }, 5, null]));
  assert.deepEqual(list.map((x) => x.sql), ["SELECT 1"]);
  const loose = parseHistory(JSON.stringify([{ sql: "SELECT 3", db: "x", at: 9, rows: "many" }]));
  assert.deepEqual(loose[0], { sql: "SELECT 3", db: "x", at: 9, ok: true, rows: null, ms: null, error: null });
});

test("timeAgo and stepHistory", () => {
  const now = 1_800_000_000_000;
  assert.equal(timeAgo(now - 10_000, now), "just now");
  assert.equal(timeAgo(now - 5 * 60_000, now), "5 min ago");
  assert.equal(timeAgo(now - 3 * 3_600_000, now), "3 h ago");
  assert.equal(timeAgo(now - 26 * 3_600_000, now), "yesterday");
  assert.equal(timeAgo(now - 4 * 86_400_000, now), "4 days ago");
  const list = [1, 2, 3];
  assert.equal(stepHistory(list, -1, 1), 0);
  assert.equal(stepHistory(list, 2, 1), 2);
  assert.equal(stepHistory(list, 0, -1), -1);
  assert.equal(stepHistory([], 0, 1), -1);
});
