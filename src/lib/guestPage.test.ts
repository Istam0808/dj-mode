// The guests' page (src-tauri/src/guest) with a document made up: what it
// sends, and when. No Tauri there either; it is tested here for want of
// another place that runs JavaScript.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const guest = (file: string) => readFileSync(new URL(`../../src-tauri/src/guest/${file}`, import.meta.url), "utf8");
const settle = () => new Promise((r) => setImmediate(r));

class El {
  tag: string;
  value = "";
  textContent = "";
  className = "";
  hidden = false;
  disabled = false;
  blurred = 0;
  dataset: Record<string, string> = {};
  children: El[] = [];
  on: Record<string, (e: unknown) => void> = {};
  constructor(tag: string) {
    this.tag = tag;
  }
  addEventListener(what: string, f: (e: unknown) => void) {
    this.on[what] = f;
  }
  append(...more: El[]) {
    this.children.push(...more);
  }
  replaceChildren(...now: El[]) {
    this.children = now;
  }
  blur() {
    this.blurred++;
  }
}

/** The page, open and talking to `answer`; time stands still until `pass`. */
async function open(answer: (what: string, body: Record<string, string>) => [number, unknown]) {
  const els = new Map<string, El>();
  const byId = (id: string) => els.get(id) ?? (els.set(id, new El(id)), els.get(id)!);
  const sent: [string, Record<string, string>][] = [];
  let now = 0;
  let n = 0;
  const timers = new Map<number, { at: number; f: () => void }>();
  vm.runInNewContext(guest("app.js"), {
    document: { getElementById: byId, createElement: (tag: string) => new El(tag), addEventListener() {}, visibilityState: "visible", title: "" },
    localStorage: { getItem: () => null, setItem() {} },
    AbortController,
    setTimeout: (f: (...a: unknown[]) => void, ms: number, ...a: unknown[]) => (timers.set(++n, { at: now + ms, f: () => f(...a) }), n),
    clearTimeout: (id: number) => timers.delete(id),
    fetch: async (url: string, o: { body: string }) => {
      const what = url.replace("/api/", "");
      const body = JSON.parse(o.body) as Record<string, string>;
      if (what !== "state") sent.push([what, body]);
      const [status, data] = what === "state" ? [200, { token: "t", title: "", search: true, items: [] }] : answer(what, body);
      return { ok: status < 400, status, json: async () => data };
    },
  });
  await settle();
  const pass = async (ms: number) => {
    for (const end = now + ms; ; ) {
      const next = [...timers].filter(([, t]) => t.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
      now = next ? next[1].at : end;
      if (!next) return;
      timers.delete(next[0]);
      next[1].f();
      await settle();
    }
  };
  const type = (text: string) => {
    byId("song").value = text;
    byId("song").on.input({});
  };
  return { byId, sent, pass, type, finds: () => sent.filter(([w]) => w === "find").map(([, b]) => b.q) };
}

const SONGS = { songs: [{ id: "1", artist: "Аврора", title: "Рассвет" }] };
const BUSY = { error: "Подождите немного и отправьте снова" };

test("a search refused as too soon is asked again, once", async () => {
  let refuse = 1;
  const page = await open(() => (refuse-- > 0 ? [429, BUSY] : [200, SONGS]));
  page.type("рассвет");
  await page.pass(400);
  assert.deepEqual(page.finds(), ["рассвет"]);
  assert.equal(page.byId("found").children.length, 0);
  await page.pass(600);
  assert.deepEqual(page.finds(), ["рассвет", "рассвет"]);
  assert.equal(page.byId("found").children.length, 1, "the song is there without another letter typed");
  assert.equal(page.byId("found").hidden, false);

  refuse = 100;
  page.type("закат");
  await page.pass(10_000);
  assert.equal(page.finds().length, 4, "but not for ever");
});

test("not again when typed on meanwhile, or refused for good", async () => {
  let status = 429;
  const page = await open((_, b) => (b.q === "рас" ? [status, BUSY] : [200, SONGS]));
  page.type("рас");
  await page.pass(500);
  page.type("рассвет");
  await page.pass(5000);
  assert.deepEqual(page.finds(), ["рас", "рассвет"]);
  status = 403;
  page.type("рас");
  await page.pass(5000);
  assert.deepEqual(page.finds(), ["рас", "рассвет", "рас"]);
});

test("«Готово» on the keyboard puts it away and sends nothing", async () => {
  const html = guest("index.html");
  const page = await open(() => [200, SONGS]);
  const fields = [...html.matchAll(/<input id="(\w+)"[^>]*enterkeyhint="done"/g)].map((m) => m[1]);
  assert.deepEqual(fields, ["song", "name"]);
  assert.equal(html.match(/<input /g)!.length, fields.length, "every field Enter could send from");
  for (const id of fields) {
    let kept = 0;
    const press = (key: string, isComposing = false) => page.byId(id).on.keydown({ key, isComposing, preventDefault: () => kept++ });
    press("а");
    press("Enter", true);
    assert.deepEqual([kept, page.byId(id).blurred], [0, 0], "letters go on");
    press("Enter");
    assert.deepEqual([kept, page.byId(id).blurred], [1, 1], id);
  }
  // The button does send.
  page.byId("song").value = "Рассвет";
  page.byId("form").on.submit({ preventDefault() {} });
  await settle();
  assert.deepEqual(page.sent, [["send", { token: "t", name: "", song: "Рассвет", message: "" }]]);
});
