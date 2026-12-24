import { test } from "node:test";
import assert from "node:assert/strict";
import {
  bytesOf,
  changedBytes,
  countSteps,
  describeHid,
  describeMessage,
  invertHelp,
  isJog,
  learnKind,
  openHid,
  sameControl,
  sameHidMaps,
  sourceHost,
  turnSteps,
  withTurn,
} from "./controllersInfo.ts";
import type { HidFound, HidMap, MidiIncoming, MidiMap } from "./types.ts";

const msg = (kind: MidiIncoming["kind"], number: number, value = 64, more: Partial<MidiIncoming> = {}): MidiIncoming => ({
  device: "DDJ-400",
  kind,
  channel: 0,
  number,
  value,
  down: value > 0,
  ...more,
});

test("a fader of two controllers is learned as one", () => {
  const hi = msg("cc", 19, 100);
  const lo = msg("cc", 51, 5);
  assert.equal(learnKind([hi], false), null, "the other half may still come");
  assert.deepEqual(learnKind([hi, lo], false), { ...hi, kind: "cc14", value: (100 << 7) | 5, down: true });
  // «Выучить» was pressed between the halves.
  const again = learnKind([lo, hi], false);
  assert.deepEqual([again?.kind, again?.number, again?.value], ["cc14", 19, (100 << 7) | 5]);
  // The newest halves make the value.
  assert.equal(learnKind([hi, msg("cc", 19, 101), lo], false)?.value, (101 << 7) | 5);
  assert.equal(describeMessage({ kind: "cc14", channel: 1, number: 19 }), "CC 19 и 51 · кан. 2");
});

test("other controllers are learned as before", () => {
  const cc = msg("cc", 19);
  assert.equal(learnKind([cc], true), cc, "nothing came after it");
  assert.equal(learnKind([msg("cc", 40)], true)?.number, 40);
  assert.equal(learnKind([msg("cc", 64)], false)?.number, 64, "no pair can have it: at once");
  for (const other of [msg("cc", 51, 1, { channel: 3 }), msg("cc", 51, 1, { device: "X" }), msg("cc", 20)]) {
    assert.equal(learnKind([cc, other], false), null);
    assert.equal(learnKind([cc, other], true), cc);
  }
  const note = msg("note", 11, 127);
  assert.equal(learnKind([msg("note", 9, 0), note], false), note, "a button let go is not what was meant");
  assert.equal(learnKind([msg("note", 9, 0)], true), null);
  assert.equal(learnKind([], true), null);
  assert.equal(learnKind([msg("pitch", 0, 8192)], false)?.kind, "pitch");
});

test("steps of the three encoders", () => {
  assert.equal(countSteps("twos", [1, 1, 3, 127, 126]), 2);
  assert.equal(countSteps("offset", [65, 66, 64, 63]), 2);
  assert.equal(countSteps("sign", [1, 2, 65, 67]), 1);
  assert.equal(countSteps("offset", [60, 60]), 8, "turned back");
  assert.equal(countSteps("fader", [10, 20]), 0);
});

test("the jog that was turned gives the steps per turn", () => {
  const row = (channel: number, number: number, mode: MidiMap["mode"], script: string): MidiMap => ({
    device: "",
    kind: "cc",
    channel,
    number,
    mode,
    deck: channel,
    script,
    label: "",
    takeover: true,
    led: false,
  });
  const rows = [row(0, 34, "offset", "jog 512"), row(1, 34, "offset", "jog 512"), row(6, 64, "twos", "browse")];
  const seen = [...Array.from({ length: 300 }, () => msg("cc", 34, 66)), msg("cc", 34, 70, { channel: 1 }), ...Array.from({ length: 400 }, () => msg("cc", 64, 60, { channel: 6 }))];
  assert.equal(turnSteps(rows, seen), 600);
  assert.equal(turnSteps(rows, []), 0);
  assert.equal(turnSteps([], seen), 0);
  assert.equal(turnSteps([{ ...rows[0], device: "другой" }], seen), 0);
  assert.ok(isJog(rows[0]) && !isJog(rows[2]) && !isJog(row(0, 1, "button", "jog 3")));
  assert.equal(withTurn("jog", 600), "jog 600");
  assert.equal(withTurn("if shift then browse else jog 512", 600), "if shift then browse else jog 600");
  assert.equal(withTurn("jog; play", 600), "jog 600; play");
});

test("a HID control's place in words", () => {
  const f = (mode: HidFound["mode"], at: number, len: number, report = 0) => describeHid({ report, at, len, mode });
  assert.equal(f("button", 3 * 8 + 5, 1), "Кнопка · байт 3, бит 5");
  assert.equal(f("fader", 7 * 8, 16), "Фейдер · байты 7–8");
  assert.equal(f("counter", 12 * 8, 8), "Энкодер · байт 12");
  assert.equal(f("delta", 12 * 8 + 4, 4), "Энкодер · байт 12, биты 4–7");
  assert.equal(f("fader", 7 * 8, 12), "Фейдер · байты 7–8, с бита 0, длина 12");
  assert.equal(f("button", 0, 1, 2), "Кнопка · байт 0, бит 0 · отчёт 2");
});

test("a HID control learned twice is found", () => {
  const map = (o: Partial<HidMap>): HidMap => ({
    device: "a",
    report: 1,
    at: 56,
    len: 8,
    mode: "fader",
    min: 0,
    max: 255,
    invert: false,
    deck: 0,
    script: "volume",
    label: "",
    takeover: true,
    ...o,
  });
  const maps = [map({}), map({ at: 80, len: 1, mode: "button" })];
  const found = (at: number, len: number, report = 1): HidFound => ({ report, at, len, mode: "fader", min: 0, max: 1023 });
  assert.equal(sameControl(maps, "a", found(56, 16)), 0, "now with its second byte");
  assert.equal(sameControl(maps, "a", found(80, 1)), 1);
  assert.equal(sameControl(maps, "a", found(81, 1)), -1, "the button beside it");
  assert.equal(sameControl(maps, "b", found(56, 8)), -1);
  assert.equal(sameControl(maps, "a", found(56, 8, 2)), -1);
  const { device, ...rest } = maps[0];
  assert.ok(sameHidMaps([{ ...rest, device }], [maps[0]]), "in another order");
  assert.ok(!sameHidMaps(maps, [maps[0]]));
  assert.ok(!sameHidMaps([maps[0]], [map({ invert: true })]));
});

test("HID controllers in use", () => {
  const device = (id: string, o = {}) => ({ id, name: id, maker: "", connected: true, picked: true, error: null, ...o });
  const view = { settings: { enabled: true, picked: ["a"], maps: [] }, supported: true, hidden: 0, devices: [device("a"), device("b", { picked: false }), device("c", { connected: false }), device("d", { error: "нет" })] };
  assert.deepEqual(openHid(view).map((d) => d.id), ["a"]);
  assert.deepEqual(openHid({ ...view, settings: { ...view.settings, enabled: false } }), []);
  assert.deepEqual(openHid(null), []);
});

test("bytes that changed", () => {
  assert.deepEqual(bytesOf("0A 1b ff"), ["0a", "1b", "ff"]);
  assert.deepEqual(bytesOf(""), []);
  assert.deepEqual(changedBytes("0a1bff", "0a 1c fe"), [1, 2]);
  assert.deepEqual(changedBytes("0A1B", "0a1b"), []);
  assert.deepEqual(changedBytes(undefined, "0a1b"), [], "nothing to compare the first one with");
  assert.deepEqual(changedBytes("0a", "0a1b"), [1]);
});

test("where a mapping comes from", () => {
  assert.equal(sourceHost("https://www.hercules.com/a/b.pdf"), "hercules.com");
  assert.equal(sourceHost("https://ts.hercules.com/x"), "ts.hercules.com");
  assert.equal(sourceHost("nonsense"), "");
});

test("whatever turns or slides can go the other way", () => {
  assert.equal(invertHelp("button"), null);
  assert.ok(invertHelp("fader"));
  assert.ok(invertHelp("counter"));
  assert.equal(invertHelp("delta"), invertHelp("counter"));
});
