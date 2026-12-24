import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { escapeIsFor } from "./escape.ts";

/** As much of an element as is asked about: what is in it, and the field it is in. */
const el = (inside: unknown[] = [], own: unknown = null) => {
  const e = { contains: (x: unknown) => x === e || inside.includes(x), closest: () => own };
  return e as unknown as Element;
};

test("an Escape closes one thing: the one on top", () => {
  const [panel, editor, podcast] = [el(), el(), el()];
  const [under, over] = [el([editor]), el([podcast])];
  const row = el();
  // Nothing else open: the panel's, also when no element has the focus.
  assert.equal(escapeIsFor(panel, row, []), true);
  assert.equal(escapeIsFor(panel, new EventTarget(), []), true);
  assert.equal(escapeIsFor(panel, null, []), true);
  // A dialog over the panel, and another over that one.
  assert.deepEqual([panel, editor].map((b) => escapeIsFor(b, row, [under])), [false, true]);
  assert.deepEqual([panel, editor, podcast].map((b) => escapeIsFor(b, row, [under, over])), [false, false, true]);
  // Closed.
  assert.equal(escapeIsFor(null, row, []), false);
});

test("a field keeps its Escape from the panels, a dialog has those of its fields", () => {
  const search = el();
  const typing = el([], search);
  assert.equal(escapeIsFor(el(), typing, []), false);
  // The panel's own field.
  assert.equal(escapeIsFor(el([search]), typing, []), true);
  const box = el();
  assert.equal(escapeIsFor(box, typing, [el([box])]), true);
});

// The components do not load here, so this reads them.
test("the panels and the new dialogs ask whose it is", () => {
  for (const name of ["ScratchView", "ScratchEditor", "ScratchBankEditor", "PodcastPanel", "Mixer"]) {
    const text = readFileSync(new URL(`../components/${name}.tsx`, import.meta.url), "utf8");
    assert.ok(text.includes("useEscape("), name);
    assert.ok(!text.includes('"Escape"'), `${name} listens on its own as well`);
  }
});
