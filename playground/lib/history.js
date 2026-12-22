// Query history: the queries you ran, newest first, kept in this browser's
// localStorage only. Pure functions over a plain array; the page does the
// reading and writing.

export const HISTORY_KEY = "littlesql.history";
export const HISTORY_MAX = 200;

/**
 * Add a run to the front of the list. Running the same SQL on the same
 * database again moves the old entry to the front instead of adding a
 * copy. Keeps at most `max` entries.
 *
 * entry: { sql, db, at (ms since 1970), ok, rows, ms, error }
 */
export function addEntry(list, entry, max = HISTORY_MAX) {
  const sql = entry.sql.trim();
  if (!sql) return list;
  const rest = list.filter((e) => !(e.sql === sql && e.db === entry.db));
  return [{ ...entry, sql }, ...rest].slice(0, max);
}

/** Entries whose SQL holds every word of `query` (any case, any order). */
export function searchHistory(list, query) {
  const words = String(query || "").toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return list;
  return list.filter((e) => {
    const sql = e.sql.toLowerCase();
    return words.every((w) => sql.includes(w));
  });
}

/** Parse what localStorage held; anything malformed is dropped. */
export function parseHistory(text) {
  let data;
  try {
    data = JSON.parse(text || "[]");
  } catch (_) {
    return [];
  }
  if (!Array.isArray(data)) return [];
  return data
    .filter((e) => e && typeof e.sql === "string" && e.sql.trim() && typeof e.db === "string" && Number.isFinite(e.at))
    .map((e) => ({
      sql: e.sql,
      db: e.db,
      at: e.at,
      ok: e.ok !== false,
      rows: Number.isFinite(e.rows) ? e.rows : null,
      ms: Number.isFinite(e.ms) ? e.ms : null,
      error: typeof e.error === "string" ? e.error : null,
    }))
    .slice(0, HISTORY_MAX);
}

/** "just now", "5 min ago", "3 h ago", "yesterday", "4 days ago", or a date. */
export function timeAgo(at, now = Date.now()) {
  const s = Math.max(0, Math.round((now - at) / 1000));
  if (s < 45) return "just now";
  const min = Math.round(s / 60);
  if (min < 60) return `${min} min ago`;
  const h = Math.round(min / 60);
  if (h < 24) return `${h} h ago`;
  const days = Math.round(h / 24);
  if (days === 1) return "yesterday";
  if (days < 7) return `${days} days ago`;
  return new Date(at).toLocaleDateString("en-SG", { day: "numeric", month: "short", year: "numeric" });
}

/**
 * Step through history from the editor (Alt+Up / Alt+Down). `index` is
 * the entry shown now (-1: the draft, not from history). Returns the new
 * index, clamped to the list.
 */
export function stepHistory(list, index, dir) {
  if (!list.length) return -1;
  return Math.max(-1, Math.min(list.length - 1, index + dir));
}
