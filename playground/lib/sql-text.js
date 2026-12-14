// Plain-text helpers for the SQL editor: split a script into statements,
// find the statement under the cursor, and the small edits behind the
// keyboard shortcuts (comment toggling, indenting). No DOM here, so the
// tests in playground/test/ can run them in Node.

const WORD = /[A-Za-z_]/;
const WORD_CHAR = /[A-Za-z0-9_$]/;

/**
 * Split `sql` at the semicolons that end statements. Quotes, comments and
 * the BEGIN ... END body of CREATE TRIGGER are respected. Returns
 * `[{ start, end }]` offsets (end is just past the semicolon, or the end
 * of the text); a piece holding only spaces and comments is left out.
 */
export function statementRanges(sql) {
  const out = [];
  let start = 0;
  let hasCode = false;
  let words = []; // the first few words of the statement
  let depth = 0; // BEGIN/CASE ... END nesting inside a trigger

  const finish = (end) => {
    if (hasCode) out.push({ start: skipSpace(sql, start), end });
    start = end;
    hasCode = false;
    words = [];
    depth = 0;
  };

  let i = 0;
  while (i < sql.length) {
    const c = sql[i];
    if (c === "-" && sql[i + 1] === "-") {
      const nl = sql.indexOf("\n", i);
      i = nl < 0 ? sql.length : nl + 1;
    } else if (c === "/" && sql[i + 1] === "*") {
      const close = sql.indexOf("*/", i + 2);
      i = close < 0 ? sql.length : close + 2;
    } else if (c === "'" || c === '"' || c === "`" || c === "[") {
      const close = c === "[" ? "]" : c;
      let j = i + 1;
      for (;;) {
        const k = sql.indexOf(close, j);
        if (k < 0) { j = sql.length; break; }
        if (close !== "]" && sql[k + 1] === close) { j = k + 2; continue; } // doubled quote
        j = k + 1;
        break;
      }
      hasCode = true;
      i = j;
    } else if (WORD.test(c)) {
      let j = i + 1;
      while (j < sql.length && WORD_CHAR.test(sql[j])) j++;
      const w = sql.slice(i, j).toUpperCase();
      hasCode = true;
      if (words.length < 4) words.push(w);
      if (isTrigger(words)) {
        if (w === "BEGIN" || w === "CASE") depth++;
        else if (w === "END" && depth > 0) depth--;
      }
      i = j;
    } else if (c === ";") {
      if (depth === 0) finish(i + 1);
      i++;
    } else {
      if (!/\s/.test(c)) hasCode = true;
      i++;
    }
  }
  finish(sql.length);
  return out;
}

function isTrigger(words) {
  if (words[0] !== "CREATE") return false;
  return words[1] === "TRIGGER" || ((words[1] === "TEMP" || words[1] === "TEMPORARY") && words[2] === "TRIGGER");
}

function skipSpace(sql, i) {
  while (i < sql.length && /\s/.test(sql[i])) i++;
  return i;
}

/**
 * The statement the cursor at `pos` is in. Between two statements (on a
 * blank line, say) it is the one just before; before the first, the
 * first. Returns `{ start, end }` or null when there is no statement.
 */
export function statementAt(sql, pos) {
  const ranges = statementRanges(sql);
  if (!ranges.length) return null;
  let best = ranges[0];
  for (const r of ranges) {
    if (r.start <= pos) best = r;
    if (pos >= r.start && pos <= r.end) return r;
  }
  return best;
}

// The [first, last) line-start offsets a selection touches. A selection
// that ends at the very start of a line does not include that line.
function lineSpan(text, start, end) {
  const first = text.lastIndexOf("\n", start - 1) + 1;
  let stop = end;
  if (end > start && text[end - 1] === "\n") stop = end - 1;
  const nl = text.indexOf("\n", stop);
  return { first, last: nl < 0 ? text.length : nl };
}

// Apply `edit(line) -> newLine` to every line in the span; returns the new
// text and selection. A caret stays on its line; a selection grows to
// cover the whole edited lines.
function editLines(text, start, end, edit) {
  const { first, last } = lineSpan(text, start, end);
  const lines = text.slice(first, last).split("\n");
  const edited = lines.map(edit);
  const block = edited.join("\n");
  const out = text.slice(0, first) + block + text.slice(last);
  if (start === end) {
    const delta = edited[0].length - lines[0].length;
    const caret = Math.max(first, start + delta);
    return { text: out, start: caret, end: caret };
  }
  return { text: out, start: first, end: first + block.length };
}

/** Comment the selected lines out with `-- `, or back in if all are. */
export function toggleComment(text, start, end) {
  const { first, last } = lineSpan(text, start, end);
  const lines = text.slice(first, last).split("\n");
  const code = lines.filter((l) => l.trim() !== "");
  const allCommented = code.length > 0 && code.every((l) => /^\s*--/.test(l));
  if (allCommented) {
    return editLines(text, start, end, (l) => l.replace(/^(\s*)-- ?/, "$1"));
  }
  const indent = Math.min(...code.map((l) => l.match(/^\s*/)[0].length), Infinity);
  const at = Number.isFinite(indent) ? indent : 0;
  return editLines(text, start, end, (l) => (l.trim() === "" ? l : `${l.slice(0, at)}-- ${l.slice(at)}`));
}

/**
 * Tab and Shift+Tab. With a caret (no selection) Tab inserts two spaces;
 * with a selection, or with Shift, every touched line is indented or
 * outdented by up to two spaces.
 */
export function indentLines(text, start, end, outdent = false) {
  if (!outdent && start === end) {
    return { text: `${text.slice(0, start)}  ${text.slice(end)}`, start: start + 2, end: start + 2 };
  }
  return editLines(text, start, end, (l) => (outdent ? l.replace(/^ {1,2}|^\t/, "") : `  ${l}`));
}

/**
 * Where `word` first appears in `sql` between `from` and `to`, matched as
 * a whole word, ignoring case, outside quotes and comments when it is a
 * plain name. Returns the offset or -1.
 */
export function findWord(sql, word, from = 0, to = sql.length) {
  if (!word) return -1;
  const hay = sql.slice(from, to);
  const plain = /^[A-Za-z_][A-Za-z0-9_$]*$/.test(word);
  if (!plain) {
    const k = hay.toLowerCase().indexOf(word.toLowerCase());
    return k < 0 ? -1 : from + k;
  }
  const re = new RegExp(`(^|[^A-Za-z0-9_$])(${word.replace(/\$/g, "\\$")})(?![A-Za-z0-9_$])`, "gi");
  let m;
  while ((m = re.exec(hay))) {
    const at = m.index + m[1].length;
    if (!insideLiteral(hay, at)) return from + at;
  }
  return -1;
}

// Is offset `pos` of `sql` inside a '...' string or a comment?
function insideLiteral(sql, pos) {
  let i = 0;
  while (i < pos) {
    const c = sql[i];
    if (c === "-" && sql[i + 1] === "-") {
      const nl = sql.indexOf("\n", i);
      if (nl < 0 || nl >= pos) return true;
      i = nl + 1;
    } else if (c === "/" && sql[i + 1] === "*") {
      const close = sql.indexOf("*/", i + 2);
      if (close < 0 || close + 2 > pos) return true;
      i = close + 2;
    } else if (c === "'") {
      let k = sql.indexOf("'", i + 1);
      while (k >= 0 && sql[k + 1] === "'") k = sql.indexOf("'", k + 2);
      if (k < 0 || k >= pos) return true;
      i = k + 1;
    } else {
      i++;
    }
  }
  return false;
}

/** 1-based line and column of offset `pos`. */
export function lineCol(text, pos) {
  const before = text.slice(0, pos);
  const line = before.split("\n").length;
  return { line, col: pos - before.lastIndexOf("\n") };
}

/** Brackets opened but not closed, outside quotes and comments. */
export function unclosedBrackets(sql) {
  let open = 0;
  let i = 0;
  while (i < sql.length) {
    const c = sql[i];
    if (c === "-" && sql[i + 1] === "-") {
      const nl = sql.indexOf("\n", i);
      i = nl < 0 ? sql.length : nl + 1;
    } else if (c === "/" && sql[i + 1] === "*") {
      const close = sql.indexOf("*/", i + 2);
      i = close < 0 ? sql.length : close + 2;
    } else if (c === "'" || c === '"') {
      let k = sql.indexOf(c, i + 1);
      while (k >= 0 && sql[k + 1] === c) k = sql.indexOf(c, k + 2);
      i = k < 0 ? sql.length : k + 1;
    } else {
      if (c === "(") open++;
      else if (c === ")") open--;
      i++;
    }
  }
  return open;
}

/** `sql` with comments and quoted text blanked out (same length). */
function codeOnly(sql) {
  let out = "";
  let i = 0;
  while (i < sql.length) {
    const c = sql[i];
    let end = -1;
    if (c === "-" && sql[i + 1] === "-") {
      const nl = sql.indexOf("\n", i);
      end = nl < 0 ? sql.length : nl;
    } else if (c === "/" && sql[i + 1] === "*") {
      const close = sql.indexOf("*/", i + 2);
      end = close < 0 ? sql.length : close + 2;
    } else if (c === "'" || c === '"' || c === "`") {
      let k = sql.indexOf(c, i + 1);
      while (k >= 0 && sql[k + 1] === c) k = sql.indexOf(c, k + 2);
      end = k < 0 ? sql.length : k + 1;
    } else if (c === "[") {
      const k = sql.indexOf("]", i + 1);
      end = k < 0 ? sql.length : k + 1;
    }
    if (end < 0) {
      out += c;
      i++;
    } else {
      out += " ".repeat(end - i);
      i = end;
    }
  }
  return out;
}

const WRITES = /\b(insert|update|delete|replace|create|drop|alter|attach|detach|vacuum|reindex|begin|commit|rollback|savepoint|release|pragma)\b/i;

/**
 * True when every statement in `sql` only reads: SELECT, WITH ... SELECT,
 * VALUES or EXPLAIN of those. Used to decide whether a query may run by
 * itself when a database opens. Errs on the side of "no".
 */
export function isReadOnly(sql) {
  const ranges = statementRanges(sql);
  if (!ranges.length) return false;
  return ranges.every(({ start, end }) => {
    const code = codeOnly(sql.slice(start, end)).trim();
    const first = /^[A-Za-z]+/.exec(code)?.[0].toLowerCase();
    if (!["select", "with", "values", "explain"].includes(first)) return false;
    return !WRITES.test(code);
  });
}
