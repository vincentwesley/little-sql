// Builds every made-up sample database with the real engine (the wasm
// build) and runs each of its examples. Skipped when the wasm has not been
// built yet: `cargo build --release --target wasm32-unknown-unknown -p
// littlesql-wasm` (scripts/build-playground.sh does it).
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { Engine } from "../engine.js";
import { SAMPLES, FILE_EXAMPLES, sampleById } from "../lib/samples.js";
import { statementRanges, isReadOnly } from "../lib/sql-text.js";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const wasmPath = [
  path.join(root, "playground/dist/littlesql.wasm"),
  path.join(root, "target/wasm32-unknown-unknown/release/littlesql_wasm.wasm"),
].find((p) => fs.existsSync(p));
const skip = wasmPath ? false : "the wasm engine is not built";

test("every sample has an id, a title, a blurb and examples", () => {
  const ids = new Set();
  for (const s of SAMPLES) {
    assert.ok(s.id && !ids.has(s.id), `duplicate or missing id ${s.id}`);
    ids.add(s.id);
    assert.ok(s.title && s.blurb, s.id);
    assert.ok(s.examples.length >= 3, `${s.id} has few examples`);
    assert.ok(s.file || typeof s.setup === "string", s.id);
    for (const ex of s.examples) assert.ok(ex.title && ex.sql.trim(), `${s.id}: ${ex.title}`);
    // The first example runs by itself when the database opens, so it must
    // only read (the empty database's first one creates a table: it waits).
    if (s.id !== "empty") assert.ok(isReadOnly(s.examples[0].sql), `${s.id}: first example writes`);
  }
  assert.equal(sampleById("nope"), null);
  assert.equal(sampleById("school").id, "school");
});

for (const s of SAMPLES.filter((x) => !x.file)) {
  test(`sample "${s.title}" builds and every example runs`, { skip }, async () => {
    const engine = await Engine.load(fs.readFileSync(wasmPath));
    engine.open(null);
    if (s.setup) {
      const built = engine.exec(s.setup, { maxRows: 0, maxSteps: 0 });
      assert.equal(built.error, null, `setup: ${built.error}`);
    }
    for (const ex of [...s.examples, ...(s.id === "empty" ? [] : FILE_EXAMPLES)]) {
      const r = engine.exec(ex.sql, { maxRows: 1000, maxSteps: 50_000_000 });
      assert.equal(r.error, null, `${ex.title}: ${r.error}`);
      assert.equal(r.results.length, statementRanges(ex.sql).length, ex.title);
    }
  });
}

test("the made-up samples are the same every time", { skip }, async () => {
  const digest = async (setup) => {
    const engine = await Engine.load(fs.readFileSync(wasmPath));
    engine.open(null);
    engine.exec(setup, { maxRows: 0, maxSteps: 0 });
    const r = engine.exec("SELECT count(*), sum(order_id * menu_id * qty) FROM order_items");
    return r.results[0].rows[0].map((c) => c[1]).join("/");
  };
  const kopitiam = sampleById("kopitiam").setup;
  assert.equal(await digest(kopitiam), await digest(kopitiam));
});
