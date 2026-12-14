// Helpers for the results table and the query plan. A row is a list of
// cells; a cell is [type, text] with type n (NULL), i (integer), r (real),
// t (text) or b (blob), as the engine's JSON report gives them.

/** A column is numeric when its values are all numbers or NULL (and not all NULL). */
export function numericColumns(r) {
  return r.columns.map((_, i) => {
    let any = false;
    for (const row of r.rows) {
      const t = row[i][0];
      if (t === "i" || t === "r") any = true;
      else if (t !== "n") return false;
    }
    return any;
  });
}

const csvField = (v) => (/[",\n\r]/.test(v) ? `"${v.replaceAll('"', '""')}"` : v);

/** The result as CSV text (NULL is an empty field). */
export function csvOf(r) {
  const lines = [r.columns.map(csvField).join(",")];
  for (const row of r.rows) lines.push(row.map(([t, v]) => (t === "n" ? "" : csvField(v))).join(","));
  return `${lines.join("\n")}\n`;
}

/** The result as tab-separated text, for pasting into a spreadsheet. */
export function tsvOf(r) {
  const clean = (v) => v.replace(/[\t\r\n]+/g, " ");
  const lines = [r.columns.map(clean).join("\t")];
  for (const row of r.rows) lines.push(row.map(([t, v]) => (t === "n" ? "" : clean(v))).join("\t"));
  return `${lines.join("\n")}\n`;
}

// SQLite's order between storage classes: NULL < numbers < text < blob.
const RANK = { n: 0, i: 1, r: 1, t: 2, b: 3 };

/** Compare two cells the way ORDER BY would (text by code point). */
export function compareCells(a, b) {
  const ra = RANK[a[0]];
  const rb = RANK[b[0]];
  if (ra !== rb) return ra - rb;
  if (ra === 1) return Number(a[1]) - Number(b[1]);
  if (ra === 0) return 0;
  return a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0;
}

/**
 * Rows sorted by column `col`, ascending or descending (a stable sort, so
 * ties keep the query's order). Returns a new array.
 */
export function sortRows(rows, col, desc = false) {
  return rows
    .map((row, i) => [row, i])
    .sort((x, y) => (desc ? -1 : 1) * compareCells(x[0][col], y[0][col]) || x[1] - y[1])
    .map(([row]) => row);
}

/** Plan lines drawn as the same tree sqlite3 prints. */
export function planText(lines) {
  const out = [];
  lines.forEach((line, i) => {
    let prefix = "";
    for (let d = 0; d < line.depth; d++) {
      let more = false;
      for (const l of lines.slice(i + 1)) {
        if (l.depth < d) break;
        if (l.depth === d) { more = true; break; }
      }
      prefix += more ? "|  " : "   ";
    }
    let last = true;
    for (const l of lines.slice(i + 1)) {
      if (l.depth < line.depth) break;
      if (l.depth === line.depth) { last = false; break; }
    }
    out.push({ text: prefix + (last ? "`--" : "|--") + line.text, line });
  });
  return out;
}

/** "1 row", "1,234 rows". */
export function plural(n, one, many = `${one}s`) {
  return `${Number(n).toLocaleString("en")} ${n === 1 ? one : many}`;
}

/** Milliseconds as "0.4 ms", "12 ms", "1.3 s". */
export function duration(ms) {
  if (ms < 10) return `${ms.toFixed(1)} ms`;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}

/** A file name for downloads: letters, digits and dashes only. */
export function fileStem(name) {
  const s = String(name || "").toLowerCase().replace(/\.[a-z0-9]+$/, "").replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
  return s || "littlesql";
}
