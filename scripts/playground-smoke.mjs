#!/usr/bin/env node
// Smoke test for the built playground (playground/dist): load the wasm
// engine in Node through the same engine.js the browser uses, open the
// demo database, run a query, an index search and an EXPLAIN, and check
// the answers. Exits non-zero on any failure.

import fs from "node:fs";
import path from "node:path";
import assert from "node:assert/strict";

const dist = path.resolve(path.dirname(new URL(import.meta.url).pathname), "../playground/dist");
const { Engine } = await import(path.join(dist, "engine.js"));

const engine = await Engine.load(fs.readFileSync(path.join(dist, "littlesql.wasm")));
engine.open(new Uint8Array(fs.readFileSync(path.join(dist, "demo.db"))));

const one = (sql) => {
  const r = engine.exec(sql);
  assert.equal(r.error, null, `${sql}: ${r.error}`);
  return r.results.at(-1);
};

// 1. A plain query.
const towns = one("SELECT count(*) FROM towns");
assert.equal(towns.rows[0][0][1], "26");

// 2. An index search, with the plan and its row counts.
const r = one("SELECT count(*), max(price) FROM resale WHERE town_id = 1 AND month >= '2026-01'");
const search = r.plan.find((l) => l.text.includes("SEARCH resale USING"));
assert.ok(search, `expected an index search, got ${JSON.stringify(r.plan)}`);
assert.ok(search.rows > 0 && search.rows < 10000, `index search visited ${search.rows} rows`);

// 3. EXPLAIN QUERY PLAN.
const eqp = one("EXPLAIN QUERY PLAN SELECT * FROM sales WHERE town = 'BEDOK'");
assert.ok(eqp.explain);
assert.ok(eqp.plan.length >= 2, JSON.stringify(eqp.plan));

// 4. Errors come back as text, and the engine keeps working.
const bad = engine.exec("SELECT * FROM no_such_table");
assert.match(bad.error, /no such table/);
assert.equal(one("SELECT 1 + 1").rows[0][0][1], "2");

// 5. The test report is there and well formed.
const results = JSON.parse(fs.readFileSync(path.join(dist, "results.json"), "utf8"));
assert.ok(results.suites.length >= 2);

// 6. Every example for the demo database runs without an error.
const { SAMPLES, FILE_EXAMPLES } = await import(path.join(dist, "lib/samples.js"));
const demo = SAMPLES.find((s) => s.file === "demo.db");
const examples = [...demo.examples, ...FILE_EXAMPLES].map((e) => e.sql);
assert.ok(examples.length >= 5);
for (const sql of examples) one(sql);

// 6b. The made-up sample databases build in the browser engine, and every
// one of their examples runs.
let built = 0;
for (const s of SAMPLES.filter((x) => !x.file)) {
  const e = await Engine.load(fs.readFileSync(path.join(dist, "littlesql.wasm")));
  e.open(null);
  if (s.setup) assert.equal(e.exec(s.setup, { maxRows: 0, maxSteps: 0 }).error, null, `${s.id} setup`);
  for (const ex of s.examples) {
    const res = e.exec(ex.sql);
    assert.equal(res.error, null, `${s.id}: ${ex.title}: ${res.error}`);
    built++;
  }
}

// 7. Writes work in the browser build, and the exported file reopens.
one("CREATE TABLE notes(id INTEGER PRIMARY KEY, body TEXT); INSERT INTO notes(body) VALUES ('hello'), ('world')");
const bytes = engine.export();
assert.ok(bytes && bytes.length > 0);
const again = await Engine.load(fs.readFileSync(path.join(dist, "littlesql.wasm")));
again.open(bytes);
const notes = again.exec("SELECT group_concat(body) FROM notes; PRAGMA integrity_check");
assert.equal(notes.error, null);
assert.equal(notes.results[0].rows[0][0][1], "hello,world");
assert.equal(notes.results[1].rows[0][0][1], "ok");

console.log(`playground smoke test passed (${examples.length} demo examples and ${built} sample examples ran)`);
