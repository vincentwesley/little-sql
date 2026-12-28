import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

// On narrow screens the editor bar sticks to the top of the screen (about 102px tall). Moving back with Shift+Tab from the
// results used to put Copy CSV, Download CSV and the query plan underneath it. Everything below the bar that can get the
// keyboard must scroll to a spot clear of it. (A browser check found it; this keeps the rule from being lost.)
const css = readFileSync(new URL("../style.css", import.meta.url), "utf8");

test("narrow screens: focused controls stop clear of the sticky editor bar", () => {
  const narrow = css.slice(css.indexOf("@media (max-width: 760px)"));
  const block = narrow.slice(0, narrow.indexOf("\n}\n"));
  assert.match(block, /\.editor-bar \{[^}]*position: sticky/);
  const m = block.match(/#workspace :is\([^)]*button[^)]*summary[^)]*\):not\(\.editor-bar \*\) \{ scroll-margin-top: ([\d.]+)rem; \}/);
  assert.ok(m, "scroll-margin-top rule for #workspace controls");
  // The bar is 6.8rem tall at 360-760px wide (select on its own row, buttons below); keep a little room.
  assert.ok(Number(m[1]) >= 7, `scroll-margin-top ${m[1]}rem is shorter than the bar`);
});
