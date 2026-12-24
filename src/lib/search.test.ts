import { test } from "node:test";
import assert from "node:assert/strict";
import { hasWords, searchWords, trackText } from "./search.ts";
import type { LibraryTrack } from "./types.ts";

const track = (artist: string, title: string, more: Partial<LibraryTrack> = {}) => ({ path: "/m/a.mp3", artist, title, album: "", genre: "", camelot: null, key: null, ...more }) as LibraryTrack;
const found = (t: LibraryTrack, typed: string) => hasWords(trackText(t), searchWords(typed));

test("every word, in any order and case, anywhere", () => {
  const t = track("Аврора", "Полуночный экспресс", { album: "Рассвет", genre: "House", camelot: "8A", key: "Am" });
  for (const typed of ["экспресс аврора", "  ПОЛУН ", "house 8a", "рассвет am"]) assert.ok(found(t, typed), typed);
  assert.ok(!found(t, "аврора закат"), "one word is not there");
  assert.deepEqual(searchWords("   "), []);
});

test("ё is е, whoever wrote which", () => {
  const birthday = track("Барбарики", "С днём рождения");
  for (const typed of ["С днем рождения", "с днём рождения", "ДНЁМ"]) assert.ok(found(birthday, typed), typed);
  assert.ok(found(track("Ёлка", "Прованс"), "елка"));
  assert.ok(found(track("Елка", "Прованс"), "ёлка"));
});

test("letters a Mac wrote as two characters", () => {
  const t = track("Чай вдвоём", "Белый пароход");
  const mac = track(t.artist.normalize("NFD"), t.title.normalize("NFD"));
  assert.notEqual(mac.title, t.title);
  assert.ok(found(mac, "белый чай вдвоем"));
  assert.ok(found(t, "белый вдвоём".normalize("NFD")));
});
