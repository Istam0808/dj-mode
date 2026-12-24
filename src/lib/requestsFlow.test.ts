import { test } from "node:test";
import assert from "node:assert/strict";
import { newestUnread, reader, requestsFlow } from "./requestsFlow.ts";
import type { RequestItem, RequestSettings, RequestsView } from "./types.ts";

const LAN = "http://192.168.1.20:8766/";
const view = (settings: Partial<RequestSettings> = {}, more: Partial<RequestsView> = {}): RequestsView => ({
  settings: { enabled: false, port: 8766, title: "", catalog: { kind: "off" }, ...settings },
  link: null,
  offline: false,
  listening: false,
  error: null,
  items: [],
  unread: 0,
  ...more,
});
const settle = () => new Promise((r) => setImmediate(r));

/** An app that answers when told to. */
function setUp() {
  const s = { shown: view(), sent: [] as RequestSettings[], said: [] as string[], asked: 0 };
  const waiting: { ok(v: RequestsView): void; no(e: unknown): void }[] = [];
  const answer = () => new Promise<RequestsView>((ok, no) => waiting.push({ ok, no }));
  const flow = requestsFlow({
    view: () => s.shown,
    show: (v) => (s.shown = v),
    get: () => (s.asked++, answer()),
    set: (settings) => (s.sent.push(settings), answer()),
    say: (msg) => s.said.push(msg),
  });
  return { s, flow, waiting };
}

test("a second change before the first is answered keeps both", async () => {
  const { s, flow, waiting } = setUp();
  flow.change({ title: "Свадьба Ани" });
  flow.change({ enabled: true });
  assert.deepEqual([s.shown.settings.title, s.shown.settings.enabled], ["Свадьба Ани", true], "both are shown at once");
  await settle();
  assert.equal(s.sent.length, 1, "one after the other: the app may take two at once in any order");
  // The app tells of the first one while the second waits.
  flow.heard(view({ title: "Свадьба Ани" }, { unread: 3 }));
  assert.equal(s.shown.settings.enabled, true, "what was changed since stays");
  assert.equal(s.shown.unread, 3, "the rest is the app's");
  waiting.shift()!.ok(view({ title: "Свадьба Ани" }));
  await settle();
  assert.deepEqual([s.sent.at(-1)!.title, s.sent.at(-1)!.enabled], ["Свадьба Ани", true]);
  waiting.shift()!.ok(view({ title: "Свадьба Ани", enabled: true }, { listening: true, link: LAN }));
  await settle();
  assert.equal(s.shown.link, LAN);
  assert.equal(s.shown.settings.title, "Свадьба Ани");
  assert.equal(waiting.length, 0);
});

test("a change that was refused: told, and shown as the app has it", async () => {
  const { s, flow, waiting } = setUp();
  flow.change({ port: 80 });
  await settle();
  waiting.shift()!.no("Порт — от 1024 до 65535");
  await settle();
  assert.deepEqual(s.said, ["Порт — от 1024 до 65535"]);
  waiting.shift()!.ok(view());
  await settle();
  assert.equal(s.shown.settings.port, 8766);
  // And the next one goes as usual.
  flow.change({ port: 9000 });
  await settle();
  assert.equal(s.sent.at(-1)!.port, 9000);
});

test("asking again brings another address, but nothing old", async () => {
  const { s, flow, waiting } = setUp();
  s.shown = view({ enabled: true }, { listening: true, link: "http://127.0.0.1:8766/", offline: true });
  void flow.refresh();
  waiting.shift()!.ok(view({ enabled: true }, { listening: true, link: LAN }));
  await settle();
  assert.deepEqual([s.shown.link, s.shown.offline], [LAN, false]);

  // A request came in after the question: the answer does not have it.
  void flow.refresh();
  flow.heard(view({ enabled: true }, { listening: true, link: LAN, unread: 1 }));
  waiting.shift()!.ok(view({ enabled: true }, { listening: true, link: LAN }));
  await settle();
  assert.equal(s.shown.unread, 1);

  // Nor does an answer take back a change on its way.
  void flow.refresh();
  flow.change({ enabled: false });
  waiting.shift()!.ok(view({ enabled: true }, { listening: true, link: LAN }));
  await settle();
  assert.equal(s.shown.settings.enabled, false);
});

const item = (id: number, unread = true) => ({ id, unread }) as RequestItem;

test("read after being before somebody, each for as long", (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let items = [item(2), item(1)];
  let read = 0;
  const r = reader(() => newestUnread(items), () => read++, 2000);
  r.look();
  t.mock.timers.tick(1500);
  // One more comes in: nobody has seen it for 2 s when the time is up.
  items = [item(3), ...items];
  t.mock.timers.tick(1000);
  assert.equal(read, 0, "a request half a second old is not read");
  t.mock.timers.tick(60_000);
  assert.equal(read, 0, "it waits for a hand");
  r.look();
  t.mock.timers.tick(1999);
  assert.equal(read, 0);
  t.mock.timers.tick(1);
  assert.equal(read, 1);

  // A hand that keeps moving does not put it off, one that comes back when
  // there is more to read starts anew.
  items = [item(4), item(3, false)];
  r.look();
  t.mock.timers.tick(1000);
  r.look();
  items = [item(5), ...items];
  t.mock.timers.tick(500);
  r.look();
  t.mock.timers.tick(1500);
  assert.equal(read, 1);
  t.mock.timers.tick(500);
  assert.equal(read, 2);

  // The newest is taken away meanwhile: the others have been read all the same.
  items = [item(7), item(6)];
  r.look();
  items = [item(6)];
  t.mock.timers.tick(2000);
  assert.equal(read, 3);

  items = [item(8, false)];
  r.look();
  t.mock.timers.tick(5000);
  assert.equal(read, 3, "nothing to read");
  items = [item(9)];
  r.look();
  r.stop();
  t.mock.timers.tick(5000);
  assert.equal(read, 3, "the panel was closed");
});
