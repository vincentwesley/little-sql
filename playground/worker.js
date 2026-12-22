// Runs the engine off the main thread so a long query never freezes the
// page. Messages in: {id, op: "open", bytes, setup} | {id, op: "exec", sql,
// maxSteps} | {id, op: "export"}. Messages out: {id, ok, ...}.
//
// "open" opens `bytes` (a SQLite file) or, with no bytes, an empty
// database, then runs the `setup` SQL if there is any: that is how the
// made-up sample databases are built.
import { Engine } from "./engine.js";

let engine = null;
let last = { bytes: null, setup: "" };

async function fresh() {
  const wasm = await (await fetch("littlesql.wasm")).arrayBuffer();
  engine = await Engine.load(wasm);
}

function openLast() {
  engine.open(last.bytes);
  if (last.setup) {
    const report = engine.exec(last.setup, { maxRows: 0, maxSteps: 0 });
    if (report.error) throw new Error(`Building the sample failed: ${report.error}`);
  }
}

self.onmessage = async (ev) => {
  const { id, op } = ev.data;
  try {
    if (!engine) await fresh();
    if (op === "open") {
      last = { bytes: ev.data.bytes || null, setup: ev.data.setup || "" };
      openLast();
      self.postMessage({ id, ok: true });
    } else if (op === "export") {
      const bytes = engine.export();
      self.postMessage({ id, ok: !!bytes, bytes, error: bytes ? null : "There is nothing to download yet." });
    } else if (op === "exec") {
      const t0 = performance.now();
      const report = engine.exec(ev.data.sql, { maxRows: 1000, maxSteps: ev.data.maxSteps });
      self.postMessage({ id, ok: true, report, millis: performance.now() - t0 });
    }
  } catch (e) {
    // A trap (a bug in the engine) leaves the module unusable: start a new
    // one and reopen the database so the page keeps working.
    let note = String(e && e.message ? e.message : e);
    if (e instanceof WebAssembly.RuntimeError) {
      note = `The engine crashed (${note}). This is a bug in Little SQL; the database was reloaded, so changes since you opened it are gone.`;
      try {
        await fresh();
        openLast();
      } catch (_) {
        engine = null;
      }
    }
    self.postMessage({ id, ok: false, error: note });
  }
};
