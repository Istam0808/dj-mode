import { test } from "node:test";
import assert from "node:assert/strict";
import { deckChoices, hasFreeDeck, linkId, parseLink, shortUrl, siteLabel } from "./links.ts";

const YT = "https://www.youtube.com/watch?v=abcDEF12_-3";

function url(text: string): string {
  const p = parseLink(text);
  assert.ok(p && "url" in p, `${text}: ${JSON.stringify(p)}`);
  return p.url;
}

function error(text: string): string {
  const p = parseLink(text);
  assert.ok(p && "error" in p, `${text}: ${JSON.stringify(p)}`);
  return p.error;
}

test("links are read as the backend reads them", () => {
  assert.equal(url("https://youtu.be/abcDEF12_-3?si=xyz&t=40"), YT);
  assert.equal(url("смотри https://www.youtube.com/watch?v=abcDEF12_-3&list=PL123&index=4 — огонь"), YT);
  assert.equal(url("https://m.youtube.com/watch?feature=share&v=abcDEF12_-3"), YT);
  assert.equal(url("https://youtube.com/shorts/abcDEF12_-3?feature=share"), YT);
  assert.equal(url("https://www.youtube.com/live/abcDEF12_-3"), YT);
  assert.equal(url("(https://youtu.be/abcDEF12_-3)."), YT, "punctuation around it");
  assert.deepEqual(parseLink("https://music.youtube.com/watch?v=abcDEF12_-3&list=RD"), { url: YT, site: "YouTube Music", youtube: true });
  assert.match(error("https://www.youtube.com/playlist?list=PL123"), /плейлист/);
  assert.match(error("https://www.youtube.com/@someone"), /канал/);
  assert.match(error("https://www.youtube.com/watch?v=short"), /Не похоже/);
  assert.equal(url("https://soundcloud.com/kora/night-drive?utm_source=x#t=1"), "https://soundcloud.com/kora/night-drive");
  assert.match(error("https://soundcloud.com/kora/sets/summer"), /плейлист/);
  assert.match(error("https://soundcloud.com/kora"), /канал/);
  assert.match(error("https://kora.bandcamp.com/album/coast"), /альбом/);
  assert.deepEqual(parseLink("http://example.org/a/b?c=d"), { url: "http://example.org/a/b?c=d", site: "example.org", youtube: false });
  for (const s of ["http://localhost:8080/a", "http://127.0.0.1/a", "http://192.168.1.5/a", "http://10.0.0.2/x", "http://172.20.1.1/", "http://[::1]/", "http://printer/", "http://nas.local/x"]) {
    assert.match(error(s), /локальной сети/, s);
  }
  assert.match(error("https://user:pw@youtube.com/watch?v=abcDEF12_-3"), /логином/);
});

test("ordinary text is not a link", () => {
  for (const s of ["Kora Night Drive", "youtube.com/watch?v=abcDEF12_-3", "", "8A 124", "file:///etc/passwd", "javascript:alert(1)"]) {
    assert.equal(parseLink(s), null, s);
  }
});

test("links are shown short and named by their site", () => {
  assert.equal(shortUrl(YT), "youtube.com/watch?v=abcDEF12_-3");
  assert.equal(shortUrl("https://soundcloud.com/a-very-long-artist-name/an-even-longer-track-name"), "soundcloud.com/a-very-long-artist-name/an…");
  assert.equal(siteLabel("www.youtube.com"), "YouTube");
  assert.equal(siteLabel("kora.bandcamp.com"), "Bandcamp");
  assert.equal(siteLabel("Example.org"), "example.org");
  assert.match(linkId(1700000000000, 0.5), /^link-[0-9a-z]+-[0-9a-z]{4}$/);
  assert.notEqual(linkId(1, 0.1), linkId(1, 0.2));
});

test("a link goes only on a deck that may take it", () => {
  const empty = { loaded: false, playing: false, title: null };
  const paused = { loaded: true, playing: false, title: "Harbour" };
  const playing = { loaded: true, playing: true, title: "Coast" };
  const c = deckChoices([playing, paused, empty, empty], 2, null, null);
  assert.deepEqual(
    c.map((x) => [x.label, x.disabled, x.replaces]),
    [
      ["A играет", true, false],
      ["На деку B — заменит «Harbour»", false, true],
    ],
  );
  assert.equal(hasFreeDeck(c), false, "C and D are not shown");
  const four = deckChoices([empty, empty, empty, paused], 4, 2, "Automix");
  assert.deepEqual(
    four.map((x) => x.label),
    ["A — Automix", "B — Automix", "C в Sandbox", "На деку D — заменит «Harbour»"],
  );
  assert.equal(hasFreeDeck(four), false);
  assert.equal(hasFreeDeck(deckChoices([paused, empty], 2, null, null)), true);
  const coming = deckChoices([{ ...empty, incoming: "Kora — Coast" }, paused], 2, null, null);
  assert.deepEqual([coming[0].label, coming[0].disabled], ["A — ждёт «Kora — Coast»", true]);
  assert.equal(hasFreeDeck(coming), false, "a deck a download is heading for is not free");
});
