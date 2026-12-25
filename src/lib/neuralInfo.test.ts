import { test } from "node:test";
import assert from "node:assert/strict";
import {
  actionsOf,
  CACHE_GB,
  downloadLabel,
  factsText,
  limitQuestion,
  newsOf,
  prepareMenu,
  prepareNote,
  prepareText,
  progressText,
  removeQuestion,
  share,
  sizeText,
  stemsLook,
  vocalOn,
  type DeckStems,
} from "./neuralInfo.ts";
import type { NeuralModel, NeuralPhase, NeuralStatus } from "./types.ts";

const SIZE = 78_636_679;
const model = (phase: NeuralPhase, more: Partial<NeuralModel> = {}): NeuralModel => ({
  id: "vocal",
  name: "Spleeter (Deezer)",
  licence: "MIT",
  page: "https://huggingface.co/csukuangfj/sherpa-onnx-spleeter-2stems",
  size: SIZE,
  phase,
  done: 0,
  message: null,
  ...more,
});
const status = (phase: NeuralPhase, vocal = true, more: Partial<NeuralModel> = {}): NeuralStatus => ({ settings: { vocal, cacheGb: 2 }, models: [model(phase, more)], cacheBytes: 0, prepare: null });

test("sizes", () => {
  assert.equal(sizeText(0), "0 МБ");
  assert.equal(sizeText(1000), "меньше 1 МБ");
  assert.equal(sizeText(SIZE), "79 МБ");
  assert.equal(sizeText(1_234_000_000), "1,2 ГБ");
  assert.equal(sizeText(2_000_000_000), "2 ГБ");
  assert.equal(sizeText(10_040_000_000), "10 ГБ");
  assert.ok(CACHE_GB.includes(status("ready").settings.cacheGb), "the usual limit is one of the choices");
});

test("how far a download is", () => {
  assert.equal(progressText({ done: 0, size: SIZE }), "Скачивается: 0 % (0 из 79 МБ)");
  assert.equal(progressText({ done: 34_500_000, size: SIZE }), "Скачивается: 43 % (34 из 79 МБ)");
  assert.equal(share({ done: SIZE - 1, size: SIZE }), 99, "not all of it yet");
  assert.equal(share({ done: SIZE, size: SIZE }), 100);
  assert.equal(share({ done: SIZE * 2, size: SIZE }), 100);
  assert.equal(share({ done: 5, size: 0 }), 0);
});

test("a stopped download goes on from where it was", () => {
  assert.equal(downloadLabel(model("absent")), "Скачать (79 МБ)");
  assert.equal(downloadLabel(model("absent", { done: 34_000_000 })), "Скачать остальное (45 МБ)");
  // All here, and wrong: from the beginning.
  assert.equal(downloadLabel(model("error", { done: SIZE })), "Скачать (79 МБ)");
});

test("the card says whose the model is, its licence and where it comes from", () => {
  assert.equal(factsText(model("absent")), "Spleeter (Deezer) · лицензия MIT · 79 МБ · huggingface.co");
  assert.equal(factsText(model("absent", { page: "" })), "Spleeter (Deezer) · лицензия MIT · 79 МБ");
});

test("the buttons of each state", () => {
  const of = (phase: NeuralPhase, done = 0) => actionsOf({ phase, done });
  assert.deepEqual(of("absent"), ["download", "files", "page"]);
  assert.deepEqual(of("error"), of("absent"), "try again, or bring the files");
  assert.deepEqual(of("downloading", 5), ["cancel"]);
  assert.deepEqual(of("checking", SIZE), []);
  assert.deepEqual(of("ready", SIZE), ["remove"]);
  // What came before it was stopped takes room.
  assert.deepEqual(of("absent", 5), ["download", "files", "page", "remove"]);
  assert.deepEqual(of("error", SIZE), ["download", "files", "page", "remove"]);
});

test("before deleting: what goes with it", () => {
  assert.match(removeQuestion("ready", 0), /^Удалить модель\? Новые треки/);
  assert.match(removeQuestion("ready", 5e6), /Готовый вокал всех треков тоже удалится/);
  assert.equal(removeQuestion("absent", 0), "Удалить скачанное? Модель можно скачать снова.");
});

test("the clean voice needs the model and the switch", () => {
  assert.equal(vocalOn(null), false);
  assert.equal(vocalOn(status("ready")), true);
  assert.equal(vocalOn(status("ready", false)), false);
  for (const phase of ["absent", "downloading", "checking", "error"] as const) assert.equal(vocalOn(status(phase)), false, phase);
});

test("a smaller limit asks first, when voices would go for it", () => {
  const kept = (cacheGb: number, cacheBytes: number) => ({ settings: { vocal: true, cacheGb }, cacheBytes });
  assert.match(limitQuestion(1, kept(20, 9e9)) ?? "", /^Хранить не больше 1 ГБ\? Лишний готовый вокал \(8 ГБ\) удалится/);
  assert.equal(limitQuestion(10, kept(20, 9e9)), null, "all of them stay");
  assert.equal(limitQuestion(1, kept(2, 1e9)), null, "just as much");
  assert.equal(limitQuestion(20, kept(10, 9e9)), null);
  // (A voice alone may be over the limit; more room deletes nothing.)
  assert.equal(limitQuestion(2, kept(1, 3e9)), null);
});

test("a download's end is said once", () => {
  const news = (was: NeuralStatus | null, now: NeuralStatus) => newsOf(was, now, false);
  const bad = status("error", false, { message: "Скачивание прервалось. Нажмите «Скачать»." });
  assert.deepEqual(news(null, bad), [], "it was so when the app started");
  assert.equal(news(status("downloading", false), bad).length, 1);
  assert.deepEqual(news(bad, bad), []);
  assert.deepEqual(news(status("downloading"), status("checking")), []);
  assert.deepEqual(news(status("checking"), status("ready")), [{ text: "Модель на месте: чистый вокал включён", settings: false }]);
  assert.deepEqual(news(status("ready"), status("ready")), []);
  assert.deepEqual(news(status("checking", false), status("ready", false)), [], "nothing is on");
  assert.deepEqual(news(status("downloading"), status("absent")), [], "stopped by hand");
});

test("away from its card, an error says what it is about and leads to the settings", () => {
  const of = (message: string | null) => newsOf(status("checking"), status("error", true, { message }), false);
  assert.deepEqual(of("Файл пришёл повреждённым и удалён. Попробуйте ещё раз."), [{ text: "Чистый вокал: файл пришёл повреждённым и удалён. Попробуйте ещё раз.", settings: true }]);
  assert.deepEqual(of(null), [{ text: "Чистый вокал: с моделью что-то не так.", settings: true }]);
  // In the middle of a set, from a deck.
  assert.match(newsOf(status("ready"), status("error", true, { message: "Модель не открылась. Скачайте её заново." }), false)[0].text, /^Чистый вокал: модель не открылась\. Скачайте/);
});

test("with the stems off, a model that came is not said to work", () => {
  const [n, ...more] = newsOf(status("checking"), status("ready"), true);
  assert.deepEqual([more.length, n.settings], [0, true]);
  assert.match(n.text, /^Модель на месте\. Стемы выключены — включите их/);
  assert.doesNotMatch(n.text, /вокал включён/);
});

test("voices made ahead", () => {
  assert.equal(prepareText({ done: 2, total: 12, title: "Название" }), "Готовлю вокал: 3 из 12 — Название");
  assert.equal(prepareText({ done: 12, total: 12, title: "" }), "Готовлю вокал: 12 из 12");
  assert.deepEqual(prepareMenu([200]), { hint: undefined, disabled: false });
  assert.deepEqual(prepareMenu([200, 0, 900]), { hint: "3", disabled: false });
  assert.deepEqual(prepareMenu([900, 721]), { hint: "> 12 мин", disabled: true });
  assert.equal(prepareMenu([720]).disabled, false, "exactly 12 minutes still goes");
  assert.equal(prepareMenu([]).disabled, true);
});

test("on starting: how many, and whether there is room", () => {
  const disk = (cacheGb: number, cacheBytes = 0, prepare: NeuralStatus["prepare"] = null) => ({ settings: { vocal: true, cacheGb }, cacheBytes, prepare });
  assert.deepEqual(prepareNote([200, 210, 220], disk(2)), { text: "Готовлю чистый вокал: 3 трека", settings: false });
  assert.equal(prepareNote([200, 900], disk(2)).text, "Готовлю чистый вокал: 1 трек (длиннее 12 минут — пропускаю: 1)");
  // A library of a thousand tracks in 2 GB: said now, not an hour later.
  const many = (n: number) => Array<number>(n).fill(240);
  const library = prepareNote(many(1000), disk(2));
  assert.match(library.text, /^Готовлю чистый вокал: 1000 треков\. Все могут не поместиться: сейчас хранится не больше 2 ГБ/);
  assert.equal(library.settings, true, "the limit is there");
  assert.deepEqual(prepareNote(many(1000), disk(20)), { text: "Готовлю чистый вокал: 1000 треков", settings: false });
  // They fit by themselves, but the voices made yesterday would go for them.
  const second = prepareNote(many(80), disk(2, 1.6e9));
  assert.match(second.text, /80 треков\. Места может не хватить, тогда готовый раньше вокал начнёт удаляться: сейчас хранится не больше 2 ГБ/);
  assert.equal(second.settings, true);
  assert.equal(prepareNote(many(10), disk(2, 1.6e9)).text, "Готовлю чистый вокал: 10 треков", "there is room for these");
  assert.match(prepareNote(many(1000), disk(2, 1.6e9)).text, /Все могут не поместиться, а готовый раньше вокал — удалиться/);
  // Picked right after others, which are not on disk yet.
  assert.match(prepareNote(many(80), disk(2, 0, { done: 0, total: 80, title: "" })).text, /Все могут не поместиться/);
});

const deck = (more: Partial<DeckStems> = {}): DeckStems => ({ loaded: true, ready: true, duration: 240, mode: "load", said: null, network: true, ...more });
const said = (state: NonNullable<DeckStems["said"]>["state"], progress = 0, neural = false) => ({ state, progress, neural });

test("the ordinary stems, as ever", () => {
  const plain = stemsLook(deck({ network: false }));
  assert.deepEqual({ ...plain, title: "" }, { long: false, progress: null, voice: null, title: "" });
  assert.match(plain.title, /^Щелчок — /);
  const working = stemsLook(deck({ ready: false, said: said("working", 0.42) }));
  assert.deepEqual([working.progress, working.voice, working.title], [0.42, null, "Стемы готовятся… 42 %"]);
  assert.match(stemsLook(deck({ ready: false, mode: "demand" })).title, /по первому нажатию/);
  assert.match(stemsLook(deck({ ready: false })).title, /ещё не готовы/);
  const long = stemsLook(deck({ ready: false, duration: 1500, said: said("long") }));
  assert.deepEqual([long.long, long.progress], [true, null]);
  assert.match(long.title, /20 минут/);
});

test("the voice being refined, then the network's", () => {
  const at = stemsLook(deck({ said: said("refining", 0.42) }));
  assert.deepEqual([at.voice, at.progress], ["refining", 0.42]);
  assert.match(at.title, /^Обычные стемы готовы, нейросеть чистит вокал… 42 %\nЩелчок — /, "and the buttons work meanwhile");
  const there = stemsLook(deck({ said: said("ready", 1, true) }));
  assert.deepEqual([there.voice, there.progress], ["neural", null]);
  assert.match(there.title, /намного тише, но не исчезнет/);
  // Switched off meanwhile: these parts stay until the next track.
  assert.equal(stemsLook(deck({ network: false, said: said("ready", 1, true) })).voice, "neural");
  // It did not work out: the ordinary ones, without a word.
  assert.equal(stemsLook(deck({ said: said("ready", 1) })).voice, null);
  // Another track, its parts not there yet.
  assert.equal(stemsLook(deck({ ready: false, said: null })).voice, null);
});

test("a track too long for the network says so", () => {
  assert.match(stemsLook(deck({ duration: 13 * 60, said: said("ready", 1) })).title, /^Трек длиннее 12 минут: вокал выделен без нейросети\n/);
  assert.doesNotMatch(stemsLook(deck({ duration: 13 * 60, said: said("ready", 1), network: false })).title, /12 минут/);
  assert.doesNotMatch(stemsLook(deck({ duration: 12 * 60 })).title, /12 минут/);
});

test("no text promises what the network does not do", async () => {
  const { readFileSync } = await import("node:fs");
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
  const card = read("../components/NeuralSection.tsx");
  assert.match(card, /намного тише, но не исчезнет совсем/);
  assert.match(card, /саксофон, хор/);
  assert.match(card, /не готовая акапелла/);
  for (const text of [card, read("./neuralInfo.ts")]) assert.doesNotMatch(text, /дБ|децибел|идеальн|полностью (?:убира|исчез)/i);
});
