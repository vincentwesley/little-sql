// Turn the engine's error messages (SQLite's own wording) into a plain
// hint, plus a "did you mean" fix when a misspelled name is close to a
// real one. Pure functions; the page passes in what the schema holds.

import { unclosedBrackets, findWord } from "./sql-text.js";

export const KEYWORDS = [
  "SELECT", "FROM", "WHERE", "GROUP", "ORDER", "BY", "HAVING", "LIMIT", "OFFSET", "JOIN", "LEFT",
  "RIGHT", "FULL", "INNER", "OUTER", "CROSS", "NATURAL", "ON", "USING", "INSERT", "INTO", "VALUES",
  "UPDATE", "SET", "DELETE", "CREATE", "TABLE", "VIEW", "INDEX", "TRIGGER", "DROP", "ALTER", "RENAME",
  "WITH", "RECURSIVE", "UNION", "ALL", "EXCEPT", "INTERSECT", "DISTINCT", "AS", "AND", "OR", "NOT",
  "NULL", "IS", "IN", "BETWEEN", "LIKE", "GLOB", "CASE", "WHEN", "THEN", "ELSE", "END", "EXISTS",
  "PRIMARY", "KEY", "REFERENCES", "DEFAULT", "CHECK", "UNIQUE", "RETURNING", "OVER", "PARTITION",
  "WINDOW", "FILTER", "EXPLAIN", "QUERY", "PLAN", "PRAGMA", "BEGIN", "COMMIT", "ROLLBACK", "ASC",
  "DESC", "REPLACE", "CONFLICT", "INTEGER", "TEXT", "REAL", "BLOB",
];

export const FUNCTIONS = [
  "abs", "avg", "ceil", "ceiling", "char", "coalesce", "concat", "concat_ws", "count", "cume_dist",
  "date", "datetime", "dense_rank", "exp", "first_value", "floor", "format", "glob", "group_concat",
  "hex", "ifnull", "iif", "instr", "json", "json_array", "json_each", "json_extract",
  "json_group_array", "json_group_object", "json_object", "json_tree", "julianday", "lag",
  "last_value", "lead", "length", "like", "ln", "log", "lower", "ltrim", "max", "min", "mod",
  "nth_value", "ntile", "nullif", "percent_rank", "pi", "pow", "power", "printf", "quote", "random",
  "rank", "replace", "round", "row_number", "rtrim", "sign", "sqrt", "strftime", "string_agg",
  "substr", "substring", "sum", "time", "total", "trim", "typeof", "unicode", "unixepoch", "upper",
  "zeroblob",
];

/**
 * Edit distance between two strings: inserts, deletes, substitutions and
 * swaps of two neighbouring letters ("FORM" is one edit from "FROM").
 */
export function levenshtein(a, b) {
  if (a === b) return 0;
  const d = Array.from({ length: a.length + 1 }, (_, i) => [i]);
  for (let j = 1; j <= b.length; j++) d[0][j] = j;
  for (let i = 1; i <= a.length; i++) {
    for (let j = 1; j <= b.length; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      d[i][j] = Math.min(d[i - 1][j] + 1, d[i][j - 1] + 1, d[i - 1][j - 1] + cost);
      if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) {
        d[i][j] = Math.min(d[i][j], d[i - 2][j - 2] + 1);
      }
    }
  }
  return d[a.length][b.length];
}

/**
 * The candidate closest to `name` (ignoring case), if it is close enough
 * to be a likely typo: at most a third of the name's length away, and
 * never more than 3 edits. A candidate that only differs in case, or by a
 * plural "s", always counts. Returns null otherwise.
 */
export function closest(name, candidates) {
  const want = name.toLowerCase();
  let best = null;
  let bestD = Infinity;
  for (const c of new Set(candidates)) {
    const low = c.toLowerCase();
    if (low === want) return c;
    let d = levenshtein(want, low);
    if (low === `${want}s` || want === `${low}s`) d = 0.5;
    if (d < bestD) { bestD = d; best = c; }
  }
  const limit = Math.min(3, Math.max(1, Math.floor(want.length / 3)));
  return bestD <= limit ? best : null;
}

// A word that is not a keyword but is one typo away from one ("FORM").
function keywordTypo(word) {
  if (!word || !/^[A-Za-z_]+$/.test(word) || word.length < 3) return null;
  if (KEYWORDS.includes(word.toUpperCase())) return null;
  return closest(word.toUpperCase(), KEYWORDS);
}

// The word right before the first whole-word `token` in `statement`.
function wordBefore(statement, token) {
  if (!statement || !token) return null;
  const at = findWord(statement, token);
  if (at < 0) return null;
  const m = /([A-Za-z_][A-Za-z0-9_]*)\s+$/.exec(statement.slice(0, at));
  return m ? m[1] : null;
}

const listOf = (names) => names.slice(0, 8).join(", ") + (names.length > 8 ? ", …" : "");

/**
 * Explain an error message from the engine.
 *
 * `ctx`: { tables: [names], columns: [names] (every column of every
 * table), statement: the SQL that failed, if known }.
 *
 * Returns { hint, token, fix } where `hint` is one or two plain sentences,
 * `token` is the text in the statement the error points at (or null), and
 * `fix` is { wrong, right } when a likely correction exists.
 */
export function explainError(message, ctx = {}) {
  const tables = ctx.tables || [];
  const columns = ctx.columns || [];
  const statement = ctx.statement || "";
  const msg = String(message || "");
  let m;

  if ((m = msg.match(/^near "([\s\S]*)": syntax error$/))) {
    const token = m[1];
    const word = /^[A-Za-z_]+$/.test(token) ? token : null;
    const isKeyword = word && KEYWORDS.includes(word.toUpperCase());
    const kw = keywordTypo(word);
    if (kw) {
      return { hint: `“${token}” is not a SQL keyword. Did you mean ${kw}?`, token, fix: { wrong: token, right: kw } };
    }
    // "SELECT a FORM t" reads FORM as a name for column a, so the error
    // lands on t: look at the word just before the token too.
    const before = wordBefore(statement, token);
    const kwBefore = keywordTypo(before);
    if (kwBefore) {
      return { hint: `“${before}” is not a SQL keyword. Did you mean ${kwBefore}?`, token: before, fix: { wrong: before, right: kwBefore } };
    }
    let hint = `Little SQL could not read the SQL at “${token}”.`;
    if (isKeyword && /^(FROM|WHERE|GROUP|ORDER|LIMIT|HAVING)$/i.test(token)) {
      hint += " Look just before it: a comma after the last column, or a missing column or value?";
    } else {
      hint += " Look just before it for a missing comma, bracket or quote, or a misspelled keyword.";
    }
    return { hint, token, fix: null };
  }

  if (/^incomplete input$/.test(msg)) {
    const open = unclosedBrackets(statement);
    let hint = "The SQL ends too early.";
    if (open > 0) hint += ` ${open === 1 ? "A bracket is" : `${open} brackets are`} opened but not closed.`;
    else hint += " Is a clause left empty at the end (WHERE, AND, a comma), or a quote not closed?";
    return { hint, token: null, fix: null };
  }

  if (/^unterminated quoted string/.test(msg)) {
    return { hint: "A quote is opened but never closed. Text values go in 'single quotes'; a ' inside one is written ''.", token: null, fix: null };
  }

  if ((m = msg.match(/^no such table: (.+)$/))) {
    const name = m[1];
    const bare = name.includes(".") ? name.slice(name.lastIndexOf(".") + 1) : name;
    // The same name is no suggestion (the table was dropped, or the list is out of date).
    const right = closest(bare, tables.filter((t) => t.toLowerCase() !== bare.toLowerCase()));
    if (right) return { hint: `There is no table or view called “${name}”. Did you mean ${right}?`, token: name, fix: { wrong: name, right } };
    const hint = tables.length
      ? `There is no table or view called “${name}”. This database has: ${listOf(tables)}.`
      : `There is no table or view called “${name}”, and this database has no tables yet. Pick a sample database in the sidebar, or create a table first.`;
    return { hint, token: name, fix: null };
  }

  if ((m = msg.match(/^no such column: (.+)$/))) {
    const name = m[1];
    const dot = name.lastIndexOf(".");
    const prefix = dot >= 0 ? name.slice(0, dot + 1) : "";
    const bare = name.slice(dot + 1);
    if (statement.includes(`"${bare}"`) && !columns.some((c) => c.toLowerCase() === bare.toLowerCase())) {
      return {
        hint: `“${bare}” is in double quotes, which SQL reads as a column name. For a text value use single quotes: '${bare}'.`,
        token: `"${bare}"`,
        fix: { wrong: `"${bare}"`, right: `'${bare.replaceAll("'", "''")}'` },
      };
    }
    const right = closest(bare, columns);
    if (right && right.toLowerCase() !== bare.toLowerCase()) {
      return { hint: `No column called “${name}” in the tables this query reads. Did you mean ${prefix}${right}?`, token: name, fix: { wrong: name, right: prefix + right } };
    }
    if (prefix) {
      return { hint: `No column called “${name}”. Check that “${prefix.slice(0, -1)}” is a table or alias in this query's FROM, and that it has that column.`, token: name, fix: null };
    }
    return { hint: `No column called “${name}” in the tables this query reads. The schema in the sidebar lists every column.`, token: name, fix: null };
  }

  if ((m = msg.match(/^no such function: (.+)$/))) {
    const name = m[1];
    const right = closest(name, FUNCTIONS);
    if (right) return { hint: `There is no function called ${name}(). Did you mean ${right}()?`, token: name, fix: { wrong: name, right } };
    return { hint: `There is no function called ${name}() in Little SQL.`, token: name, fix: null };
  }

  if ((m = msg.match(/^wrong number of arguments to function (\w+)/))) {
    return { hint: `${m[1]}() was given the wrong number of values inside its brackets.`, token: m[1], fix: null };
  }

  if ((m = msg.match(/^ambiguous column name: (.+)$/))) {
    return { hint: `More than one table in this query has a column called “${m[1]}”. Put the table name or alias in front, like t.${m[1]}.`, token: m[1], fix: null };
  }

  if ((m = msg.match(/^(table|index|view|trigger) (.+) already exists$/))) {
    return { hint: `A ${m[1]} called ${m[2]} is already there. Use CREATE ${m[1].toUpperCase()} IF NOT EXISTS, or DROP ${m[1].toUpperCase()} ${m[2]} first.`, token: null, fix: null };
  }

  if ((m = msg.match(/^table (\S+) has (\d+) columns but (\d+) values were supplied$/))) {
    return { hint: `${m[1]} has ${m[2]} columns, but each row gave ${m[3]}. Name the columns you fill: INSERT INTO ${m[1]}(col1, col2) VALUES (...).`, token: null, fix: null };
  }

  if ((m = msg.match(/^(NOT NULL|UNIQUE|CHECK|FOREIGN KEY|PRIMARY KEY) constraint failed(?:: (.+))?$/))) {
    const what = m[2] || "";
    const hints = {
      "NOT NULL": `${what} must have a value; it cannot be NULL.`,
      UNIQUE: `A row with the same ${what} is already there, and ${what} must be unique.`,
      "PRIMARY KEY": `A row with the same key ${what} is already there.`,
      CHECK: `A value broke the rule CHECK (${what}) set on the table.`,
      "FOREIGN KEY": "A value points at a row that does not exist in the other table.",
    };
    return { hint: `${hints[m[1]]} Nothing in this statement was saved.`, token: null, fix: null };
  }

  if (/row-visit limit/.test(msg)) {
    return { hint: "Stopped after 50 million row visits so the page stays responsive. Add a WHERE or LIMIT, and check that a recursive CTE has a condition that ends it.", token: null, fix: null };
  }

  if (/do not have the same number of result columns/.test(msg)) {
    return { hint: "Each SELECT joined by UNION, EXCEPT or INTERSECT must return the same number of columns.", token: null, fix: null };
  }

  if (/^sub-select returns \d+ columns/.test(msg)) {
    return { hint: "A subquery used as a single value (or after IN) must return exactly one column.", token: null, fix: null };
  }

  if (/term out of range/.test(msg)) {
    return { hint: "A number in GROUP BY or ORDER BY means a column of the result by position (1 is the first). That number is past the last column.", token: null, fix: null };
  }

  if (/^no database is open/.test(msg)) {
    return { hint: "Pick a database in the sidebar first.", token: null, fix: null };
  }

  if (/^cannot (start|commit|rollback)/.test(msg)) {
    return { hint: "BEGIN starts a transaction and COMMIT or ROLLBACK ends it; they cannot nest.", token: null, fix: null };
  }

  return { hint: "", token: null, fix: null };
}

/** True for errors found while reading the SQL, before anything ran. */
export function isParseError(message) {
  return /^(near ".*": syntax error|incomplete input|unterminated quoted string|malformed )/s.test(String(message || ""));
}
