import { test } from "node:test";
import assert from "node:assert/strict";
import { guestName, qrCode, requestSearch, searchText, songFinder, songLabel, voiceGroups } from "./audienceInfo.ts";
import { hasWords, searchWords, trackText } from "./search.ts";
import type { LibraryTrack } from "./types.ts";

const track = (artist: string, title: string) => ({ path: `/m/${artist} - ${title}.mp3`, artist, title }) as LibraryTrack;

test("voices by language, Russian first", () => {
  const groups = voiceGroups([
    { id: "Samantha", name: "Samantha", lang: "en-US" },
    { id: "Daniel", name: "Daniel", lang: "en-GB" },
    { id: "Anna", name: "Anna", lang: "de-DE" },
    { id: "Yuri", name: "Юрий", lang: "ru-RU" },
    { id: "Milena", name: "Милена", lang: "ru_RU" },
    { id: "X", name: "X", lang: "" },
  ]);
  assert.deepEqual(groups.map((g) => g.lang), ["ru", "en", "", "de"]);
  assert.equal(groups[0].label, "Русский");
  assert.deepEqual(groups[0].voices, [{ id: "Milena", label: "Милена" }, { id: "Yuri", label: "Юрий" }]);
  assert.deepEqual(groups[1].voices.map((v) => v.label), ["Daniel · Великобритания", "Samantha · Соединенные Штаты"], "the same name may speak for two countries");
  assert.deepEqual(groups[3].voices, [{ id: "Anna", label: "Anna" }]);
  assert.deepEqual(voiceGroups([]), []);
});

test("the song a guest may have meant", () => {
  const express = track("Аврора", "Полуночный экспресс");
  const remix = track("Аврора", "Полуночный экспресс (Mono Lake Remix)");
  const birthday = track("Барбарики", "С днём рождения");
  const love = track("Mono Lake", "Love");
  const blood = track("Кино", "Группа крови [Remastered 2019]");
  const untitled = track("", "");
  const find = songFinder([untitled, remix, express, birthday, love, blood]);
  assert.equal(find("аврора - полуночный ЭКСПРЕСС"), express, "in any order and case, the shorter one");
  assert.equal(find("Полуночный экспресс Mono Lake"), remix, "every word counts");
  assert.equal(find("полуноч"), express, "the beginning of a word");
  assert.equal(find("С днем рождения"), birthday, "ё and е");
  assert.equal(find("Поставьте, пожалуйста, «С днём рождения» для Ани!"), birthday, "the title among other words");
  assert.equal(find("включите группа крови кино"), blood, "without what is in brackets");
  assert.equal(find("all you need is love"), null, "one word is no song");
  assert.equal(find("поставьте Love от Mono Lake"), love, "unless its artist is there too");
  assert.equal(find("night"), null, "not in the middle of a word");
  for (const nothing of ["", "  ", "?!", "а", "Руки Вверх"]) assert.equal(find(nothing), null, nothing);
  assert.equal(songFinder([])("Кино"), null);
  // A tag written on a Mac may have "й" as two characters.
  assert.equal(songFinder([track("", "Зимний сон".normalize("NFD"))])("зимний сон")?.artist, "");
});

test("a guest's words for the search box", () => {
  assert.equal(searchText(" Аврора — Полуночный экспресс! "), "Аврора Полуночный экспресс");
  assert.equal(searchText("AC/DC, T.N.T."), "AC DC T N T");
  assert.equal(searchText("…"), "");
});

test("«Найти» finds what «В Automix» would take", () => {
  const birthday = track("Барбарики", "С днём рождения");
  const thunder = track("AC/DC", "Thunderstruck (Live)");
  const stop = track("Journey", "Don't Stop Believin'");
  const tracks = [birthday, thunder, stop];
  const find = songFinder(tracks);
  for (const [song, meant] of [
    ["С днем рождения", birthday],
    ["Поставьте, пожалуйста, «С днём рождения» для Ани!", birthday],
    ["thunderstruck ac/dc", thunder],
    ["dont stop believin", stop],
  ] as const) {
    assert.equal(find(song), meant, song);
    const words = searchWords(requestSearch(song, find(song)));
    assert.deepEqual(tracks.filter((t) => hasWords(trackText(t), words)), [meant], song);
  }
  assert.equal(requestSearch("Thunderstruck", thunder), "Thunderstruck", "the guest's words where they do: other versions show too");
  assert.equal(requestSearch("Руки Вверх — Крошка моя", null), "Руки Вверх Крошка моя", "no such track: as it was typed");
});

test("names", () => {
  assert.equal(songLabel(track("Аврора", "Рассвет")), "Аврора — Рассвет");
  assert.equal(songLabel(track("", "Рассвет")), "Рассвет");
  assert.equal(guestName({ name: "" }), "Без имени");
  assert.equal(guestName({ name: "Аня" }), "Аня");
});

test("the code is dark on white in every theme", () => {
  const svg = qrCode("http://192.168.1.20:8766/");
  assert.match(svg, /^<svg /);
  assert.match(svg, /fill="#ffffff"/);
  assert.match(svg, /fill="#0b0d12"/);
  assert.notEqual(svg, qrCode("http://192.168.1.21:8766/"));
});
