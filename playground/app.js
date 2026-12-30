// The playground page: talks to the engine in worker.js and draws the
// editor, schema, history, results, query plans and the test report.
// The logic that needs no page lives in lib/ (tested in playground/test/).

import { SAMPLES, FILE_EXAMPLES, sampleById } from "./lib/samples.js";
import {
  statementRanges, statementAt, toggleComment, indentLines, findWord, lineCol, isReadOnly,
} from "./lib/sql-text.js";
import { explainError, isParseError } from "./lib/errors.js";
import { HISTORY_KEY, addEntry, searchHistory, parseHistory, timeAgo, stepHistory } from "./lib/history.js";
import {
  numericColumns, csvOf, sortRows, planText, plural, duration, fileStem,
} from "./lib/results.js";

const $ = (s) => document.querySelector(s);
const sqlBox = $("#sql");
const isMac = /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
const MOD = isMac ? "⌘" : "Ctrl";

// ------------------------------------------------------------ storage

const DRAFTS_KEY = "littlesql.drafts";
const DB_KEY = "littlesql.db";
const OLD_SQL_KEY = "littlesql.sql"; // before drafts were kept per database

function load(key) {
  try { return localStorage.getItem(key); } catch (_) { return null; }
}
function save(key, value) {
  try { localStorage.setItem(key, value); } catch (_) { /* private mode or full */ }
}

let drafts = {};
try { drafts = JSON.parse(load(DRAFTS_KEY) || "{}") || {}; } catch (_) { drafts = {}; }
if (typeof drafts !== "object" || Array.isArray(drafts)) drafts = {};
if (!drafts.hdb && load(OLD_SQL_KEY)) drafts.hdb = load(OLD_SQL_KEY);
let history = parseHistory(load(HISTORY_KEY));

// ------------------------------------------------------------ worker

const worker = new Worker("worker.js", { type: "module" });
let nextId = 1;
const pending = new Map();
worker.onmessage = (ev) => {
  const p = pending.get(ev.data.id);
  pending.delete(ev.data.id);
  if (p) p(ev.data);
};
worker.onerror = (ev) => {
  showError(`The engine could not start: ${ev.message || "unknown error"}.`, {
    hint: "This page needs a browser with WebAssembly and module workers (any current Chrome, Edge, Firefox or Safari).",
  });
};
function call(msg) {
  return new Promise((resolve) => {
    const id = nextId++;
    pending.set(id, resolve);
    worker.postMessage({ ...msg, id });
  });
}

// ------------------------------------------------------------ helpers

function el(tag, attrs = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v == null || v === false) continue;
    if (k === "class") e.className = v;
    else if (k === "text") e.textContent = v;
    else e.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children) if (c != null) e.append(c);
  return e;
}

const fmtInt = (n) => Number(n).toLocaleString("en");
const quoteName = (name) => (/^[A-Za-z_][A-Za-z0-9_]*$/.test(name) ? name : `"${name.replaceAll('"', '""')}"`);

function flash(button, text) {
  const label = button.textContent;
  button.textContent = text;
  setTimeout(() => { button.textContent = label; }, 1500);
}

async function copyText(text, button) {
  try {
    await navigator.clipboard.writeText(text);
    flash(button, "Copied");
  } catch (_) {
    flash(button, "Copy failed");
  }
}

function downloadBlob(blob, name) {
  const url = URL.createObjectURL(blob);
  const a = el("a", { href: url, download: name });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

// ------------------------------------------------------------ editor

// Replace the editor's text with `next` as one edit, so Ctrl+Z undoes it,
// then select [start, end).
function applyText(next, start, end) {
  const old = sqlBox.value;
  let p = 0;
  while (p < old.length && p < next.length && old[p] === next[p]) p++;
  let s = 0;
  while (s < old.length - p && s < next.length - p && old[old.length - 1 - s] === next[next.length - 1 - s]) s++;
  const insert = next.slice(p, next.length - s);
  sqlBox.focus();
  sqlBox.setSelectionRange(p, old.length - s);
  let done = false;
  if (document.execCommand) {
    done = insert ? document.execCommand("insertText", false, insert)
      : p < old.length - s ? document.execCommand("delete") : true;
  }
  if (!done || sqlBox.value !== next) {
    sqlBox.value = next; // fallback: loses the undo step, keeps the text right
  }
  sqlBox.setSelectionRange(start, end);
  editorChanged();
}

function setEditor(text) {
  sqlBox.value = text;
  sqlBox.setSelectionRange(0, 0);
  sqlBox.scrollTop = 0;
  editorChanged();
}

function insertAtCursor(text) {
  const { selectionStart: a, selectionEnd: b, value } = sqlBox;
  const before = value.slice(0, a);
  const pad = before && !/[\s(,.]$/.test(before) ? " " : "";
  const piece = pad + text;
  applyText(value.slice(0, a) + piece + value.slice(b), a + piece.length, a + piece.length);
}

let errorLine = 0;
function drawGutter() {
  const lines = sqlBox.value.split("\n").length;
  const out = [];
  for (let i = 1; i <= lines; i++) out.push(i === errorLine ? `<b>${i}</b>` : String(i));
  $("#gutter").innerHTML = out.join("\n");
  $("#gutter").scrollTop = sqlBox.scrollTop;
}

function drawCursor() {
  const { line, col } = lineCol(sqlBox.value, sqlBox.selectionStart);
  const sel = Math.abs(sqlBox.selectionEnd - sqlBox.selectionStart);
  $("#cursor-pos").textContent = `Line ${line}, column ${col}${sel ? ` · ${plural(sel, "character")} selected` : ""}`;
}

let draftTimer = 0;
function editorChanged() {
  drawGutter();
  drawCursor();
  clearTimeout(draftTimer);
  draftTimer = setTimeout(() => {
    if (!current) return;
    drafts[current.id] = sqlBox.value;
    save(DRAFTS_KEY, JSON.stringify(drafts));
  }, 300);
}

let historyIndex = -1;
let draftBeforeHistory = "";
let tabLeaves = false; // after Esc, Tab moves focus out of the editor

sqlBox.addEventListener("input", () => { historyIndex = -1; editorChanged(); });
sqlBox.addEventListener("scroll", () => { $("#gutter").scrollTop = sqlBox.scrollTop; });
for (const ev of ["keyup", "click", "select", "focus"]) sqlBox.addEventListener(ev, drawCursor);
sqlBox.addEventListener("blur", () => { tabLeaves = false; });

sqlBox.addEventListener("keydown", (ev) => {
  const mod = ev.ctrlKey || ev.metaKey;
  if (ev.key === "Escape") { tabLeaves = true; return; }
  if (ev.key === "Tab" && !mod && !ev.altKey) {
    if (tabLeaves) return; // let the browser move focus
    ev.preventDefault();
    const r = indentLines(sqlBox.value, sqlBox.selectionStart, sqlBox.selectionEnd, ev.shiftKey);
    applyText(r.text, r.start, r.end);
    return;
  }
  tabLeaves = false;
  if (mod && ev.key === "Enter") {
    ev.preventDefault();
    run(ev.shiftKey ? "statement" : "auto");
  } else if (mod && (ev.key === "/" || ev.code === "Slash")) {
    ev.preventDefault();
    const r = toggleComment(sqlBox.value, sqlBox.selectionStart, sqlBox.selectionEnd);
    applyText(r.text, r.start, r.end);
  } else if (ev.altKey && (ev.key === "ArrowUp" || ev.key === "ArrowDown")) {
    ev.preventDefault();
    browseHistory(ev.key === "ArrowUp" ? 1 : -1);
  }
});

function browseHistory(dir) {
  const list = history.filter((e) => e.db === current?.id);
  const usable = list.length ? list : history;
  if (!usable.length) return setStatus("No queries in your history yet.");
  if (historyIndex === -1) draftBeforeHistory = sqlBox.value;
  historyIndex = stepHistory(usable, historyIndex, dir);
  const text = historyIndex === -1 ? draftBeforeHistory : usable[historyIndex].sql;
  const keep = historyIndex;
  applyText(text, text.length, text.length);
  historyIndex = keep; // applyText's input handling must not reset it
  setStatus(historyIndex === -1 ? "Back to your draft." : `History ${historyIndex + 1} of ${usable.length}: ${timeAgo(usable[historyIndex].at)}.`);
}

// Select text in the editor and scroll it into view.
function revealInEditor(start, end) {
  sqlBox.focus();
  sqlBox.setSelectionRange(start, end);
  const { line } = lineCol(sqlBox.value, start);
  const lh = parseFloat(getComputedStyle(sqlBox).lineHeight) || 21;
  const top = (line - 1) * lh;
  if (top < sqlBox.scrollTop || top > sqlBox.scrollTop + sqlBox.clientHeight - lh * 2) {
    sqlBox.scrollTop = Math.max(0, top - lh * 2);
  }
  drawCursor();
}

// ------------------------------------------------------------ status and errors

function setStatus(text, tone = "") {
  const s = $("#status");
  s.textContent = text;
  s.className = `status ${tone}`.trim();
}

let errorTarget = null; // { start, end } in the editor, for "Show in editor"
let errorFix = null; // { start, end, right, scope }

function showError(message, { hint = "", target = null, fix = null } = {}) {
  const box = $("#error");
  box.hidden = !message;
  $("#error-message").textContent = message || "";
  $("#error-hint").textContent = hint;
  $("#error-hint").hidden = !hint;
  errorTarget = target;
  errorFix = fix;
  $("#error-show").hidden = !target;
  $("#error-fix").hidden = !fix;
  if (fix) $("#error-fix").textContent = `Use ${fix.right} and run again`;
  errorLine = target ? lineCol(sqlBox.value, target.start).line : 0;
  drawGutter();
}

$("#error-show").addEventListener("click", () => {
  if (errorTarget) revealInEditor(errorTarget.start, errorTarget.end);
});
$("#error-fix").addEventListener("click", () => {
  if (!errorFix) return;
  const { start, end, right, scope, ranStart, ranEnd } = errorFix;
  const v = sqlBox.value;
  applyText(v.slice(0, start) + right + v.slice(end), start, start + right.length);
  // Run the same thing again: for a selection, select it (with the fix).
  if (scope === "selection") sqlBox.setSelectionRange(ranStart, ranEnd + right.length - (end - start));
  run(scope);
});

// Work out where in the editor an error points, and what to suggest.
function describeError(message, ran, results) {
  const ranges = statementRanges(ran.text);
  let idx = Math.min(results.length, ranges.length - 1);
  const ctx = { tables: schema.tables, columns: schema.columns, statement: ranges[idx] ? ran.text.slice(ranges[idx].start, ranges[idx].end) : ran.text };
  let info = explainError(message, ctx);
  // A parse error stops the whole run before anything executes, so find
  // the statement that holds the token instead.
  if (isParseError(message) && info.token) {
    const found = ranges.findIndex((r) => findWord(ran.text, info.token, r.start, r.end) >= 0);
    if (found >= 0 && found !== idx) {
      idx = found;
      info = explainError(message, { ...ctx, statement: ran.text.slice(ranges[idx].start, ranges[idx].end) });
    }
  }
  const range = ranges[idx];
  let target = null;
  let fix = null;
  const fresh = sqlBox.value === ran.full; // the editor still holds what ran
  if (range && fresh) {
    const at = info.token ? findWord(ran.text, info.token, range.start, range.end) : -1;
    if (at >= 0) {
      target = { start: ran.offset + at, end: ran.offset + at + info.token.length };
      if (info.fix && info.fix.wrong === info.token) {
        fix = { ...target, right: info.fix.right, scope: ran.scope, ranStart: ran.offset, ranEnd: ran.offset + ran.text.length };
      }
    } else {
      target = { start: ran.offset + range.start, end: ran.offset + range.end };
    }
  }
  return { idx, count: ranges.length, hint: info.hint, target, fix };
}

// ------------------------------------------------------------ results

function renderPlan(lines) {
  const pre = el("pre", { class: "plan", tabindex: "0" }); // scrolls sideways on phones, so keyboard users must reach it
  pre.append("QUERY PLAN\n");
  for (const { text, line } of planText(lines)) {
    pre.append(text);
    if (line.loops !== undefined) {
      pre.append(el("span", { class: "stat", text: `   loops=${fmtInt(line.loops)} rows=${fmtInt(line.rows)}` }));
    }
    pre.append("\n");
  }
  return pre;
}

function renderTable(r) {
  const nums = numericColumns(r);
  const table = el("table", { class: "grid" });
  const head = el("tr", {}, el("th", { class: "rownum", scope: "col", "aria-label": "Row number", text: "#" }));
  const body = el("tbody");
  let sort = { col: -1, desc: false };

  const fill = () => {
    const rows = sort.col < 0 ? r.rows : sortRows(r.rows, sort.col, sort.desc);
    body.replaceChildren();
    if (!rows.length) {
      body.append(el("tr", {}, el("td", { class: "empty", colspan: String(r.columns.length + 1), text: "No rows" })));
      return;
    }
    rows.forEach((row, n) => {
      const tr = el("tr", {}, el("td", { class: "rownum", text: String(n + 1) }));
      for (const [t, text] of row) tr.append(el("td", { class: t, text, title: text.length > 40 ? text : null }));
      body.append(tr);
    });
  };

  r.columns.forEach((c, i) => {
    const btn = el("button", { class: "sort", type: "button", title: r.rows.length < r.rowCount ? `Sort the ${fmtInt(r.rows.length)} rows shown` : "Sort by this column" },
      el("span", { text: c }), el("span", { class: "arrow", "aria-hidden": "true" }));
    const th = el("th", { scope: "col", class: nums[i] ? "num" : null }, btn);
    btn.addEventListener("click", () => {
      // ascending, descending, then back to the query's own order
      if (sort.col !== i) sort = { col: i, desc: false };
      else if (!sort.desc) sort = { col: i, desc: true };
      else sort = { col: -1, desc: false };
      for (const other of head.querySelectorAll("th[aria-sort]")) other.removeAttribute("aria-sort");
      if (sort.col === i) th.setAttribute("aria-sort", sort.desc ? "descending" : "ascending");
      fill();
    });
    head.append(th);
  });
  table.append(el("thead", {}, head), body);
  fill();
  // A click on a long value shows all of it (and another hides it again).
  body.addEventListener("click", (ev) => {
    const td = ev.target.closest("td");
    if (td && !td.classList.contains("rownum") && !getSelection().toString()) td.classList.toggle("open");
  });
  return el("div", { class: "table-wrap" }, table);
}

function renderResult(r, index, total) {
  const box = el("article", { class: "result" });
  const shown = r.rows.length < r.rowCount ? ` · showing the first ${fmtInt(r.rows.length)}` : "";
  const what = r.columns.length && !r.explain
    ? `${plural(r.rowCount, "row")}${shown}`
    : r.explain ? "Query plan"
      : r.changes ? `${plural(r.changes, "row")} changed` : "Done";
  const actions = el("div", { class: "result-actions" });
  if (r.columns.length && r.rows.length && !r.explain) {
    const copy = el("button", { class: "ghost small", type: "button", text: "Copy CSV", title: "Copy these rows as CSV" });
    copy.addEventListener("click", () => copyText(csvOf(r), copy));
    const dl = el("button", { class: "ghost small", type: "button", text: "Download CSV", title: "Save these rows as a CSV file" });
    dl.addEventListener("click", () => downloadBlob(new Blob([csvOf(r)], { type: "text/csv" }), `${fileStem(current?.label)}-result-${index + 1}.csv`));
    actions.append(copy, dl);
  }
  const head = el("header", { class: "result-head" },
    total > 1 ? el("span", { class: "badge", text: `${index + 1}` }) : null,
    el("strong", { text: what }),
    el("code", { class: "result-sql", text: r.sql.replace(/\s+/g, " "), title: r.sql }),
    actions);
  box.append(head);
  if (r.plan.length) {
    const det = el("details", { class: "plan-box", open: r.explain || total === 1 ? true : null },
      el("summary", { text: `Query plan${r.pageReads ? ` · ${plural(r.pageReads, "page")} read` : ""}` }),
      renderPlan(r.plan));
    box.append(det);
  }
  if (r.columns.length && !r.explain) box.append(renderTable(r));
  return box;
}

// ------------------------------------------------------------ running

let busy = false;

// What to run: "all", "selection", "statement" or "auto" (the selection if
// there is one, else everything).
function scopeText(scope) {
  const v = sqlBox.value;
  const a = sqlBox.selectionStart;
  const b = sqlBox.selectionEnd;
  if ((scope === "auto" || scope === "selection") && a !== b) {
    return { scope: "selection", text: v.slice(Math.min(a, b), Math.max(a, b)), offset: Math.min(a, b) };
  }
  if (scope === "statement") {
    const r = statementAt(v, a);
    if (r) return { scope, text: v.slice(r.start, r.end), offset: r.start };
  }
  return { scope: "all", text: v, offset: 0 };
}

async function run(scope = "auto") {
  if (busy || !current) return;
  const ran = { ...scopeText(scope), full: sqlBox.value };
  if (!ran.text.trim()) return setStatus("Nothing to run: the editor is empty.");
  busy = true;
  $("#run").disabled = true;
  $("#run-current").disabled = true;
  setStatus("Running…", "busy");
  showError("");
  const res = await call({ op: "exec", sql: ran.text, maxSteps: 50_000_000 });
  busy = false;
  $("#run").disabled = false;
  $("#run-current").disabled = false;
  const out = $("#results");
  out.replaceChildren();

  if (!res.ok) {
    setStatus("");
    showError(res.error);
    remember(ran.text, { ok: false, error: res.error });
    return;
  }
  const { report, millis } = res;
  const n = report.results.length;
  report.results.forEach((r, i) => out.append(renderResult(r, i, n)));

  // A statement that changed the schema (DROP, CREATE, ALTER) comes before the error is explained, so its
  // suggestions use the tables as they are now, not as they were before the run.
  const changedSchema = report.results.some((r) => r.changes || /^\s*(create|drop|alter)\b/i.test(r.sql));
  if (changedSchema) await refreshSchema();
  if (report.error) {
    const where = describeError(report.error, ran, report.results);
    const which = where.count > 1 ? `Statement ${where.idx + 1} of ${where.count} failed` : "It failed";
    const before = isParseError(report.error)
      ? "Nothing ran: the SQL could not be read."
      : n ? `${plural(n, "statement")} ran, then ${which.toLowerCase()}.` : `${which}.`;
    setStatus(before, "bad");
    showError(report.error, where);
  } else {
    const time = duration(millis);
    setStatus(ran.scope === "statement" ? `Ran the statement at the cursor in ${time}.`
      : ran.scope === "selection" ? `Ran the selection (${plural(n, "statement")}) in ${time}.`
        : `Ran ${plural(n, "statement")} in ${time}.`, "good");
  }
  const last = report.results.at(-1);
  remember(ran.text, {
    ok: !report.error,
    error: report.error || null,
    rows: last && last.columns.length ? last.rowCount : null,
    ms: Math.round(millis * 10) / 10,
  });
}

function remember(sql, info) {
  history = addEntry(history, { sql, db: current.id, at: Date.now(), ...info });
  historyIndex = -1;
  save(HISTORY_KEY, JSON.stringify(history));
  drawHistory();
}

$("#run").addEventListener("click", () => run("auto"));
$("#run-current").addEventListener("click", () => run("statement"));

// ------------------------------------------------------------ schema

const schema = { tables: [], columns: [], objects: [] };

async function exec(sql) {
  const res = await call({ op: "exec", sql, maxSteps: 0 });
  if (!res.ok) throw new Error(res.error);
  if (res.report.error) throw new Error(res.report.error);
  return res.report.results;
}

const q = (name) => `"${name.replaceAll('"', '""')}"`;

async function refreshSchema() {
  let objects = [];
  try {
    const [res] = await exec("SELECT type, name, tbl_name FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' ORDER BY type = 'view', name");
    const rows = res.rows.map((r) => r.map((c) => c[1]));
    for (const [type, name] of rows.filter((r) => r[0] === "table" || r[0] === "view")) {
      const obj = { type, name, columns: [], indexes: rows.filter((r) => r[0] === "index" && r[2] === name).map((r) => r[1]), rows: null };
      try {
        const [info] = await exec(`PRAGMA table_info(${q(name)})`);
        obj.columns = info.rows.map((c) => ({ name: c[1][1], type: c[2][1], notNull: c[3][1] === "1", pk: c[5][1] !== "0" }));
        if (!obj.columns.length) {
          // table_info has nothing for a view: read its column names instead.
          const [cols] = await exec(`SELECT * FROM ${q(name)} LIMIT 0`);
          obj.columns = cols.columns.map((c) => ({ name: c, type: "", notNull: false, pk: false }));
        }
      } catch (_) { /* a view over a missing table, say */ }
      if (type === "table") {
        try {
          const [count] = await exec(`SELECT count(*) FROM ${q(name)}`);
          obj.rows = Number(count.rows[0][0][1]);
        } catch (_) { /* leave it out */ }
      }
      objects.push(obj);
    }
  } catch (e) {
    objects = [];
    $("#schema").replaceChildren(el("li", { class: "muted small", text: String(e.message) }));
  }
  schema.objects = objects;
  schema.tables = objects.map((o) => o.name);
  schema.columns = [...new Set(objects.flatMap((o) => o.columns.map((c) => c.name)))];
  drawSchema();
}

const expanded = new Set();

function drawSchema() {
  const box = $("#schema");
  const filter = $("#schema-filter").value.trim().toLowerCase();
  box.replaceChildren();
  if (!schema.objects.length) {
    box.append(el("li", { class: "muted small empty-note", text: "No tables yet. Try the first example, or CREATE TABLE." }));
    return;
  }
  let shown = 0;
  for (const o of schema.objects) {
    const nameHit = !filter || o.name.toLowerCase().includes(filter);
    const colHits = filter ? o.columns.filter((c) => c.name.toLowerCase().includes(filter)) : [];
    if (!nameHit && !colHits.length) continue;
    shown++;
    const open = expanded.has(o.name) || (filter && colHits.length > 0);
    const id = `cols-${shown}`;
    const toggle = el("button", { class: "obj-toggle", type: "button", "aria-expanded": String(!!open), "aria-controls": id },
      el("span", { class: "caret", "aria-hidden": "true" }),
      el("span", { class: "obj-name", text: o.name }),
      el("span", { class: `kind ${o.type}`, text: o.type }),
      o.rows != null ? el("span", { class: "rows", text: fmtInt(o.rows), title: `${plural(o.rows, "row")}` }) : null);
    const peek = el("button", { class: "peek", type: "button", title: `Show the first 100 rows of ${o.name}`, "aria-label": `Show the first 100 rows of ${o.name}`, text: "▶" });
    const cols = el("ul", { class: "cols", id, hidden: open ? null : true });
    for (const c of o.columns) {
      const hit = filter && c.name.toLowerCase().includes(filter);
      const flags = [c.pk ? "PK" : "", c.notNull && !c.pk ? "not null" : ""].filter(Boolean).join(" · ");
      const btn = el("button", { class: `col${hit ? " hit" : ""}`, type: "button", title: `Type ${c.name} into the editor` },
        el("span", { class: "col-name", text: c.name }),
        el("span", { class: "col-type", text: [c.type, flags].filter(Boolean).join(" · ") }));
      btn.addEventListener("click", () => insertAtCursor(quoteName(c.name)));
      cols.append(el("li", {}, btn));
    }
    for (const ix of o.indexes) cols.append(el("li", { class: "ix", text: `index ${ix}` }));
    toggle.addEventListener("click", () => {
      const now = cols.hidden;
      cols.hidden = !now;
      toggle.setAttribute("aria-expanded", String(now));
      if (now) expanded.add(o.name); else expanded.delete(o.name);
    });
    peek.addEventListener("click", () => {
      setEditor(`SELECT * FROM ${quoteName(o.name)} LIMIT 100;`);
      run("all");
    });
    box.append(el("li", { class: "obj" }, el("div", { class: "obj-head" }, toggle, peek), cols));
  }
  if (!shown) box.append(el("li", { class: "muted small empty-note", text: `Nothing matches “${filter}”.` }));
}

$("#schema-filter").addEventListener("input", drawSchema);

// ------------------------------------------------------------ history

function drawHistory() {
  const box = $("#history");
  const list = searchHistory(history, $("#history-filter").value);
  $("#history-count").textContent = history.length ? String(history.length) : "";
  $("#history-clear").hidden = !history.length;
  box.replaceChildren();
  if (!history.length) {
    box.append(el("li", { class: "muted small empty-note", text: "Queries you run show up here." }));
    return;
  }
  if (!list.length) {
    box.append(el("li", { class: "muted small empty-note", text: "No query in your history matches that." }));
    return;
  }
  const now = Date.now();
  for (const e of list.slice(0, 100)) {
    const db = sampleById(e.db)?.title || (e.db === "file" ? "Your file" : e.db);
    const result = e.ok ? (e.rows != null ? plural(e.rows, "row") : "done") : "error";
    const btn = el("button", { class: "h-item", type: "button", title: `Put this query in the editor\n\n${e.sql}` },
      el("code", { class: "h-sql", text: e.sql }),
      el("span", { class: "h-meta" },
        el("span", { class: `dot ${e.ok ? "ok" : "bad"}`, "aria-hidden": "true" }),
        el("span", { text: `${result} · ${db} · ${timeAgo(e.at, now)}` })));
    btn.addEventListener("click", () => {
      setEditor(e.sql);
      setStatus(e.db === current?.id ? "Loaded from your history. Ctrl+Enter runs it." : `Loaded from your history; it was run on ${db}.`);
      sqlBox.focus();
    });
    box.append(el("li", {}, btn));
  }
}

$("#history-filter").addEventListener("input", drawHistory);
$("#history-clear").addEventListener("click", () => {
  if (!confirm(`Delete all ${plural(history.length, "query", "queries")} in your history? This cannot be undone.`)) return;
  history = [];
  save(HISTORY_KEY, "[]");
  drawHistory();
});

// Sidebar tabs (Schema / History).
const sideTabs = [...document.querySelectorAll(".side-tab")];
function showSide(name, focus = false) {
  for (const t of sideTabs) {
    const on = t.dataset.side === name;
    t.classList.toggle("active", on);
    t.setAttribute("aria-selected", String(on));
    t.tabIndex = on ? 0 : -1;
    $(`#side-${t.dataset.side}`).hidden = !on;
    if (on && focus) t.focus();
  }
}
for (const t of sideTabs) {
  t.addEventListener("click", () => showSide(t.dataset.side));
  t.addEventListener("keydown", (ev) => {
    if (ev.key !== "ArrowRight" && ev.key !== "ArrowLeft") return;
    ev.preventDefault();
    const i = sideTabs.indexOf(t);
    showSide(sideTabs[(i + 1) % sideTabs.length].dataset.side, true);
  });
}

// On a phone the schema and history fold away under one button.
const narrow = matchMedia("(max-width: 760px)");
function setSideOpen(open) {
  $("#side-panels").classList.toggle("folded", !open);
  $("#side-toggle").setAttribute("aria-expanded", String(open));
}
$("#side-toggle").addEventListener("click", () => setSideOpen($("#side-panels").classList.contains("folded")));
setSideOpen(!narrow.matches);
narrow.addEventListener?.("change", (ev) => setSideOpen(!ev.matches));

// ------------------------------------------------------------ databases

let current = null; // { id, label, bytes, setup, examples }

function fillDatabaseMenu() {
  const menu = $("#db-select");
  const samples = el("optgroup", { label: "Sample databases" });
  for (const s of SAMPLES) samples.append(el("option", { value: s.id, text: s.real ? `${s.title} (real data)` : s.title }));
  const own = el("optgroup", { label: "Your own" }, el("option", { value: "file", text: "Open a SQLite file…" }));
  menu.append(samples, own);
}

function fillExamples(examples) {
  const menu = $("#examples");
  menu.replaceChildren(el("option", { value: "", text: `Examples (${examples.length})` }));
  examples.forEach((ex, i) => menu.append(el("option", { value: String(i), text: ex.title })));
  menu.value = "";
}

async function openDatabase(db, { runNow = true } = {}) {
  if (current) {
    drafts[current.id] = sqlBox.value;
    save(DRAFTS_KEY, JSON.stringify(drafts));
  }
  setStatus("");
  showError("");
  $("#results").replaceChildren();
  $("#db-status").textContent = db.file ? "Downloading…" : "Building…";
  $("#db-select").value = db.id;
  $("#db-blurb").textContent = db.blurb || "";
  let bytes = db.bytes || null;
  try {
    if (db.file && !bytes) {
      const resp = await fetch(db.file);
      if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
      bytes = new Uint8Array(await resp.arrayBuffer());
    }
  } catch (e) {
    showError(`${db.title} could not be downloaded (${e.message || e}).`, { hint: "Check your connection and pick it again." });
    $("#db-status").textContent = current ? `Still on ${current.label}.` : "Nothing is open.";
    if (current) $("#db-select").value = current.id;
    return false;
  }
  $("#db-status").textContent = "Opening…";
  const res = await call({ op: "open", bytes, setup: db.setup || "" });
  if (!res.ok) {
    $("#db-status").textContent = "Could not open it.";
    showError(`${db.title}: ${res.error}`, { hint: db.id === "file" ? "Is it a SQLite database file? Little SQL names any feature it does not support yet." : "" });
    if (current) {
      // Put the engine back on the database that was open before.
      $("#db-select").value = current.id;
      await call({ op: "open", bytes: current.bytes, setup: current.setup });
      $("#db-status").textContent = `Still on ${current.label}.`;
    }
    return false;
  }
  if (current?.id !== db.id) {
    $("#schema-filter").value = "";
    expanded.clear();
  }
  current = { id: db.id, label: db.title, bytes, setup: db.setup || "", file: db.file, examples: db.examples, blurb: db.blurb };
  if (db.id !== "file") save(DB_KEY, db.id);
  const size = !bytes ? "" : bytes.length < 1048576 ? ` · ${Math.max(1, Math.round(bytes.length / 1024))} KB` : ` · ${(bytes.length / 1048576).toFixed(1)} MB`;
  $("#db-status").textContent = db.id === "file" ? `${db.title}${size}` : `Ready${size}`;
  fillExamples(db.examples);
  await refreshSchema();
  const draft = drafts[db.id];
  setEditor(draft && draft.trim() ? draft : db.examples[0]?.sql || "");
  setStatus(`${db.title} is open.`);
  if (runNow && isReadOnly(sqlBox.value)) run("all");
  return true;
}

$("#db-select").addEventListener("change", (ev) => {
  const v = ev.target.value;
  if (v === "file") {
    if (current) $("#db-select").value = current.id; // until a file is picked
    $("#file-input").click();
    return;
  }
  const s = sampleById(v);
  if (s) openDatabase(s);
});

$("#file-input").addEventListener("change", async (ev) => {
  const f = ev.target.files[0];
  ev.target.value = "";
  if (!f) return;
  const bytes = new Uint8Array(await f.arrayBuffer());
  const ok = await openDatabase({ id: "file", title: f.name, bytes, blurb: "Your own file. It is read here in your browser and never uploaded.", examples: FILE_EXAMPLES }, { runNow: false });
  if (ok) {
    const menu = $("#db-select");
    menu.querySelector('option[value="file"]').textContent = f.name;
    menu.value = "file";
  }
});

$("#download").addEventListener("click", async () => {
  const res = await call({ op: "export" });
  if (!res.ok) return showError(res.error);
  downloadBlob(new Blob([res.bytes], { type: "application/vnd.sqlite3" }), `${fileStem(current?.label)}.db`);
});

$("#reset").addEventListener("click", () => {
  if (!current) return;
  if (!confirm(`Open ${current.label} fresh? Changes you made to it in this page are thrown away (your query and history stay).`)) return;
  const keep = sqlBox.value;
  openDatabase({ ...current, title: current.label }, { runNow: false }).then((ok) => {
    if (ok) { setEditor(keep); setStatus(`${current.label} is back to how it was.`); }
  });
});

$("#examples").addEventListener("change", (ev) => {
  const i = ev.target.value;
  if (i === "" || !current) return;
  const ex = current.examples[Number(i)];
  setEditor(ex.sql);
  ev.target.value = "";
  run("all");
});

// ------------------------------------------------------------ shortcuts

const dialog = $("#shortcuts");
function openShortcuts() {
  if (dialog.showModal) dialog.showModal(); else dialog.setAttribute("open", "");
}
$("#shortcuts-open").addEventListener("click", openShortcuts);
$("#shortcuts-close").addEventListener("click", () => dialog.close?.());
dialog.addEventListener("click", (ev) => { if (ev.target === dialog) dialog.close(); });

document.addEventListener("keydown", (ev) => {
  const typing = ev.target.closest?.("input, textarea, select, [contenteditable]");
  const mod = ev.ctrlKey || ev.metaKey;
  if (!typing && ev.key === "?" && !mod) {
    ev.preventDefault();
    openShortcuts();
  } else if (mod && ev.key.toLowerCase() === "k" && !ev.shiftKey && !ev.altKey) {
    ev.preventDefault();
    showPage("query");
    setSideOpen(true);
    showSide("schema");
    $("#schema-filter").focus();
    $("#schema-filter").select();
  } else if (mod && ev.key === "Enter" && !typing && $("#page-query").classList.contains("active")) {
    ev.preventDefault();
    run(ev.shiftKey ? "statement" : "auto");
  }
});

if (isMac) {
  $("#run-keys").textContent = "⌘ ↵";
  for (const k of dialog.querySelectorAll("kbd")) if (k.textContent === "Ctrl") k.textContent = "⌘";
  $("#editor-help").textContent = `${MOD}+Enter runs · ${MOD}+Shift+Enter runs the statement at the cursor · ? lists every shortcut`;
}

// ------------------------------------------------------------ pages

const tabs = [...document.querySelectorAll(".tab")];
function showPage(name, focus = false) {
  const tab = tabs.find((t) => t.dataset.page === name) || tabs[0];
  for (const t of tabs) {
    const on = t === tab;
    t.classList.toggle("active", on);
    t.setAttribute("aria-selected", String(on));
    t.tabIndex = on ? 0 : -1;
  }
  for (const p of document.querySelectorAll(".page")) p.classList.toggle("active", p.id === `page-${tab.dataset.page}`);
  if (focus) tab.focus();
}
for (const tab of tabs) {
  tab.addEventListener("click", () => {
    showPage(tab.dataset.page);
    history_replace(tab.dataset.page);
  });
  // Arrow keys move between tabs, as in other tab lists.
  tab.addEventListener("keydown", (ev) => {
    const i = tabs.indexOf(tab);
    const j = ev.key === "ArrowRight" ? i + 1 : ev.key === "ArrowLeft" ? i - 1 : null;
    if (j === null) return;
    ev.preventDefault();
    const next = tabs[(j + tabs.length) % tabs.length];
    next.click();
    next.focus();
  });
}
function history_replace(page) {
  window.history.replaceState(null, "", page === "query" ? location.pathname : `#${page}`);
}
showPage(location.hash.slice(1));

// ------------------------------------------------------------ test report

function rateTable(suite) {
  const table = el("table", { class: "rates" });
  table.append(el("thead", {}, el("tr", {},
    el("th", { text: "Feature" }), el("th", { text: "Files" }), el("th", { text: "Passed" }),
    el("th", { text: "Failed" }), el("th", { text: "Rate" }), el("th", {}, el("span", { class: "sr-only", text: "Rate bar" })))));
  const body = el("tbody");
  const row = (c, cls) => {
    const bar = el("div", { class: c.fail ? "bar bad" : "bar" }, el("span"));
    bar.firstChild.style.width = `${c.pass_rate}%`;
    return el("tr", { class: cls || "" },
      el("td", { text: c.name }), el("td", { text: fmtInt(c.files) }),
      el("td", { text: fmtInt(c.pass) }), el("td", { text: fmtInt(c.fail) }),
      el("td", { text: `${c.pass_rate.toFixed(2)} %` }), el("td", { class: "barcell" }, bar));
  };
  for (const c of suite.categories) body.append(row(c));
  body.append(row({ name: "Total", files: suite.files, ...suite.total }, "total"));
  table.append(body);
  return el("div", { class: "rates-wrap" }, table);
}

const SUITE_NOTES = {
  "sqllogictest full corpus":
    "Every file of SQLite's sqllogictest corpus. Records that do not apply to SQLite (skipif sqlite / onlyif another engine) are not counted.",
  "sqllogictest sample":
    "The 49-file sample CI runs on every push (which files and why: tests/slt/MANIFEST.md).",
  differential:
    "The same queries run through sqlite3 and Little SQL, answers compared. One row per feature file; known gaps still count as failures.",
};

async function loadTests() {
  const box = $("#tests");
  try {
    const data = await (await fetch("results.json")).json();
    $("#tests-summary").textContent =
      `Measured against ${data.reference} on ${data.date}. Any error, crash, timeout or unsupported feature counts as a failure; rates are rounded down. ` +
      `In read mode the real sqlite3 runs each file's CREATE and INSERT statements, and those are never counted as passes; in native mode Little SQL runs everything itself.`;
    for (const s of data.suites) {
      const title = s.suite === "differential" ? "Differential tests" : `${s.suite}, ${s.mode} mode`;
      box.append(el("div", { class: "suite" },
        el("h3", { text: title }),
        el("p", { class: "muted", text: SUITE_NOTES[s.suite] || "" }),
        rateTable(s)));
    }
  } catch (e) {
    $("#tests-summary").textContent = `The test report could not be loaded (${e.message}).`;
  }
}

// ------------------------------------------------------------ start

fillDatabaseMenu();
drawHistory();
loadTests();
openDatabase(sampleById(load(DB_KEY)) || SAMPLES[0]);
