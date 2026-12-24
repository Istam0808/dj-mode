import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { untilLetGo } from "./hold.ts";

const pointer = (type: string, pointerId: number) => Object.assign(new Event(type), { pointerId });

test("a pad is let go of with its pointer, once, wherever the pad is by then", () => {
  // The window: the button itself is never asked.
  const at = new EventTarget();
  const said: string[] = [];
  untilLetGo(1, () => said.push("one"), at);
  untilLetGo(7, () => said.push("seven"), at);
  at.dispatchEvent(pointer("pointermove", 1));
  assert.deepEqual(said, []);
  at.dispatchEvent(pointer("pointercancel", 7));
  assert.deepEqual(said, ["seven"], "another finger holds on");
  at.dispatchEvent(pointer("pointerup", 1));
  at.dispatchEvent(pointer("pointerup", 1));
  at.dispatchEvent(pointer("pointercancel", 7));
  assert.deepEqual(said, ["seven", "one"]);
  // The next press is its own.
  untilLetGo(1, () => said.push("again"), at);
  at.dispatchEvent(pointer("pointerup", 1));
  assert.deepEqual(said, ["seven", "one", "again"]);
});

// lib/pads.ts talks to the backend and does not load here, so this reads it.
test("the pads on the screen are held that way", () => {
  const pads = readFileSync(new URL("./pads.ts", import.meta.url), "utf8");
  assert.ok(pads.includes("untilLetGo(e.pointerId, () => padUp(deck, page, i))"));
  assert.ok(!/onPointer(Up|Cancel)/.test(pads), "a release from the button as well would be a second one");
});
