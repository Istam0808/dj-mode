import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { blankText, change, copyOf, draftOf, dropOnEditor, endAt, grabAt, guideAt, hitAt, moveBy, newClip, newImage, newText, nudge, redo, reorder, rest, room, roughSize, sameList, select, sized, spanAt, spot, startAt, takeDrops, tickStep, undo, withCursor, withItem, zoomed, type Span } from "./overlayEdit.ts";
import type { Overlay } from "./types.ts";

const text = newText(10, 200);

test("undo goes back a step at a time, a drag or a word being one", () => {
  let d = draftOf([text]);
  assert.equal(undo(d), d);
  assert.equal(redo(d), d);
  d = select(d, 0);
  for (const x of [0.1, 0.2, 0.3]) d = change(d, [moveBy(text, x, 0)], 0, "drag 1");
  assert.equal(d.past.length, 1);
  // Another drag is another step, even of the same kind.
  d = change(rest(d), [moveBy(text, 0.4, 0)], 0, "drag 1");
  assert.equal(d.past.length, 2);
  d = change(d, [], -1);
  assert.deepEqual([d.list.length, d.sel], [0, -1]);
  // What was selected comes back with it.
  d = undo(d);
  assert.deepEqual([d.list[0].x, d.sel], [0.9, 0]);
  d = undo(d);
  assert.equal(d.list[0].x, 0.8);
  d = undo(d);
  assert.ok(sameList(d.list, [text]), "as it was opened: nothing to save");
  d = redo(redo(d));
  assert.equal(d.list[0].x, 0.9);
  // A change after undo: there is nothing to redo any more.
  d = change(d, [sized(text, 0.2)]);
  assert.equal(redo(d), d);
});

test("a change that changes nothing is no step", () => {
  const d = change(draftOf([text]), [{ ...text }], 0, "size");
  assert.deepEqual([d.past.length, d.sel], [0, 0]);
});

test("selecting ends what went on", () => {
  let d = change(draftOf([text]), [sized(text, 0.2)], 0, "size");
  d = select(select(d, -1), 0);
  d = change(d, [sized(text, 0.3)], 0, "size");
  assert.equal(d.past.length, 2);
});

test("undo takes back one press of an arrow, or all of a held one", () => {
  let d = select(draftOf([text]), 0);
  const press = (code: string, held = false, far = false) => (d = nudge(d, code, far, held)!);
  for (let i = 0; i < 20; i++) press("ArrowRight");
  assert.equal(d.list[0].x, 0.6);
  press("ArrowDown", false, true);
  assert.equal(d.list[0].y, 0.55);
  d = undo(d);
  assert.deepEqual([d.list[0].x, d.list[0].y], [0.6, 0.5], "the placing is not lost with it");
  const steps = d.past.length;
  press("ArrowLeft");
  for (let i = 0; i < 30; i++) press("ArrowLeft", true);
  assert.equal(d.past.length, steps + 1);
  assert.equal(undo(d).list[0].x, 0.6);
  assert.equal(nudge(d, "KeyA", false, false), null);
  // Nothing selected: nothing moves.
  assert.ok(sameList(nudge(select(d, -1), "ArrowUp", false, false)!.list, d.list));
});

test("a time typed past the other edge does not squash the item", () => {
  const see = (o: Overlay | null) => o && [o.start, o.end];
  assert.deepEqual(see(startAt(text, 12, 200)), [12, 15]);
  assert.deepEqual(see(startAt(text, 14.9, 200)), [14.9, 15]);
  // Later than its end: all of it goes there.
  assert.deepEqual(see(startAt(text, 60, 200)), [60, 65]);
  assert.deepEqual(see(startAt(text, 15, 200)), [15, 20]);
  assert.deepEqual(see(startAt(text, 198, 200)), [198, 200]);
  assert.deepEqual(see(endAt(text, 12, 200)), [10, 12]);
  assert.deepEqual(see(endAt(text, 10.1, 200)), [10, 10.1]);
  assert.deepEqual(see(endAt(text, 900, 200)), [10, 200]);
  for (const t of [0, 9, 10, 10.05]) assert.equal(endAt(text, t, 200), null, `${t}`);
});

test("new items stand at the cursor and inside the track", () => {
  assert.deepEqual([text.start, text.end, text.x, text.y, text.fadeIn, text.fadeOut], [10, 15, 0.5, 0.5, 0.4, 0.4]);
  assert.deepEqual(room(198, 5, 200), { start: 198, end: 200 });
  // At the end itself there is no room: the last seconds.
  assert.deepEqual(room(200, 5, 200), { start: 195, end: 200 });
  assert.deepEqual(room(-3, 5, 200), { start: 0, end: 5 });
  assert.deepEqual(room(1, 5, 2), { start: 1, end: 2 });
  assert.deepEqual(room(2, 5, 2), { start: 0, end: 2 });
  const clip = newClip("/a/b.mp4", 12.5, 60, 200);
  assert.deepEqual([clip.start, clip.end, clip.size], [60, 72.5, 1]);
  assert.equal(newClip("/a/b.mp4", 500, 60, 200).end, 200, "no longer than the track");
  assert.equal(newImage("/a/b.png", 0, 200).size, 0.4);
});

test("a copy goes to the cursor, or aside when that is in the item", () => {
  const far = copyOf(text, 100, 200);
  assert.deepEqual([far.start, far.end, far.x], [100, 105, 0.5]);
  const near = copyOf(text, 12, 200);
  assert.deepEqual([near.start, near.end, near.x, near.y], [10, 15, 0.54, 0.54]);
});

test("order on the screen", () => {
  const list: Overlay[] = [text, newImage("a.png", 0, 9), newImage("b.png", 0, 9)];
  assert.deepEqual(reorder(list, 0, 1).map((o) => o.kind), ["image", "text", "image"]);
  assert.equal(reorder(list, 0, -1), list);
  assert.equal(reorder(list, 2, 1), list);
});

test("a text without words is found before the app refuses it", () => {
  assert.equal(blankText([text]), -1);
  assert.equal(blankText([text, { ...text, text: " \n " } as Overlay]), 1);
});

test("places", () => {
  assert.equal(guideAt(0.34, 0.01), 1 / 3);
  assert.equal(guideAt(0.4, 0.01), null);
  // It cannot be lost off the screen, nor shrink to nothing.
  assert.equal(moveBy(text, 9, -9).x, 1.5);
  assert.equal(moveBy(text, 9, -9).y, -0.5);
  assert.deepEqual([sized(text, 0).size, sized(text, 9).size], [0.02, 1.5]);
  assert.deepEqual(spot(0, 2, 0.2, 0.1), { x: 0.14, y: 0.91 });
  assert.deepEqual(spot(1, 1, 0.2, 0.1), { x: 0.5, y: 0.5 });
  // A clip over the whole frame has nowhere to go.
  assert.deepEqual(spot(0, 0, 1, 1), { x: 0.5, y: 0.5 });
  const two = roughSize({ ...text, text: "Раз\nДва, три" } as Overlay);
  assert.ok(two.h > 0.2 && two.w > 0.2 && two.w < 0.4);
});

test("the pointer takes the highest item under it", () => {
  const r = (left: number) => ({ left, top: 0, right: left + 10, bottom: 10 });
  assert.equal(hitAt([r(0), r(5), null], 7, 5), 1);
  assert.equal(hitAt([r(0), r(5), null], 2, 5), 0);
  assert.equal(hitAt([r(0), null], 50, 5), -1);
});

test("a press on a bar", () => {
  assert.deepEqual([93, 97, 103, 150, 197, 205, 207].map((x) => grabAt(100, 200, x)), [null, "start", "start", "move", "end", "end", null]);
  // A bar of 8 px still has a middle.
  assert.deepEqual([101, 104, 107].map((x) => grabAt(100, 108, x)), ["start", "move", "end"]);
  assert.equal(tickStep(4), 15);
  assert.equal(tickStep(60), 1);
  assert.equal(tickStep(0.01), 600);
});

test("the time line goes with the cursor until it is moved off it", () => {
  let s: Span = { start: 0, len: 40, away: false };
  // It runs out of what is seen: a page on.
  assert.equal(withCursor(s, 39, 240), s);
  s = withCursor(s, 41, 240);
  assert.deepEqual(s, { start: 37, len: 40, away: false });
  // Zoomed in at 200 with the cursor at 70: it stays there, however long the track plays.
  s = zoomed({ start: 0, len: 240, away: false }, 1 / 6, 200, 70, 240);
  assert.deepEqual([Math.round(s.start), s.len, s.away], [167, 40, true]);
  for (const t of [70, 100, 160]) assert.equal(withCursor(s, t, 240), s);
  // Scrolled on, too.
  s = spanAt(s.start + 20, s.len, 160, 240);
  assert.equal(withCursor(s, 170, 240), s);
  // The cursor comes into it: they go together again.
  s = withCursor(s, 190, 240);
  assert.equal(s.away, false);
  assert.ok(withCursor({ ...s, start: 100 }, 190, 240).start > 180);
  // Moved, but the cursor is still seen: that is not away.
  assert.equal(spanAt(50, 40, 70, 240).away, false);
  assert.deepEqual(spanAt(500, 40, 230, 240), { start: 200, len: 40, away: false });
  assert.deepEqual(spanAt(-5, 40, 230, 240), { start: 0, len: 40, away: true });
  // About a place that is not seen: about the middle. No further than the track.
  assert.deepEqual(zoomed({ start: 100, len: 40, away: true }, 0.5, 20, 20, 240), { start: 110, len: 20, away: true });
  assert.deepEqual(zoomed({ start: 100, len: 40, away: true }, 99, 20, 20, 240), { start: 0, len: 240, away: false });
  // An item picked is shown; one that is seen already moves nothing.
  assert.deepEqual(withItem({ start: 100, len: 40, away: false }, text, 110, 240), { start: 0, len: 40, away: true });
  s = { start: 12, len: 40, away: true };
  assert.equal(withItem(s, text, 110, 240), s);
});

test("files dropped on the window go to the open editor", () => {
  const got: string[][] = [];
  assert.equal(dropOnEditor(["a"], 0, 0), false);
  const off = takeDrops((paths) => got.push(paths));
  assert.equal(dropOnEditor(["b", "c"], 0, 0), true);
  off();
  assert.equal(dropOnEditor(["d"], 0, 0), false);
  assert.deepEqual(got, [["b", "c"]]);
});

// The components do not load here, so this reads them.
test("nothing closes the editor past the question, and files reach it first", () => {
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
  const editor = read("../components/VideoEditor.tsx");
  assert.ok(editor.includes("useEscape(true, box,"));
  // Two ways out: saved, or left with leave(), which asks.
  assert.equal(editor.match(/\bonClose\(\)/g)?.length, 2);
  assert.match(editor, /if \(unsaved\) \{\s+asking\.current = true;\s+const sure = await ask\(/);
  // A file still being opened is a change too: saving waits for it, and a
  // window closed meanwhile does nothing with it, least of all with a deck.
  assert.match(editor, /const unsaved = changed \|\| opening > 0;/);
  assert.match(editor, /onClick=\{\(\) => void save\(\)\} disabled=\{busy \|\| opening > 0 \|\| !changed\}/);
  const wait = editor.slice(editor.indexOf("const openMedia"), editor.indexOf("const addFiles"));
  assert.match(wait, /await inTime\(api\.overlayMedia[\s\S]+await inTime\(probe[\s\S]+if \(!here\.current\) return null;\s+setFiles/);
  assert.equal(editor.match(/api\.overlayMedia\(/g)?.length, 1, "opened nowhere else");
  // Dropped on the window while it is open, they load no deck and add no folder.
  const app = read("../App.tsx");
  const [first, then] = ["dropOnEditor(paths", "document.elementFromPoint("].map((part) => app.indexOf(part));
  assert.ok(first > 0 && first < then);
});

test("the editor says when the overlays could not be read as a whole", () => {
  const editor = readFileSync(new URL("../components/VideoEditor.tsx", import.meta.url), "utf8");
  assert.match(editor, /setOver\(o\);\s+setError\(o\.note \?\? null\);/);
});
