// Pad pages: what each of the 8 pads does on each page. Shared by the
// on-screen pads and the keyboard.
import { api } from "./api";
import { ROLL_SIZES } from "./format";
import { useStore, type PadPage } from "./store";

export const PAD_PAGES: { id: PadPage; label: string; help: string }[] = [
  { id: "cues", label: "HOT CUES", help: "Клик — поставить или вызвать, Shift / правый клик — удалить. В режиме SLIP играет, пока держишь" },
  { id: "roll", label: "LOOP ROLL", help: "Луп, пока пэд зажат; потом трек идёт с того места, где был бы. Shift — размер ¾" },
  { id: "loop", label: "LOOP", help: "Мгновенный луп заданной длины; повторный клик выключает" },
  { id: "saved", label: "SAVED LOOPS", help: "Пустой слот — сохранить текущий луп (или новый на 4 доли). Клик — взвести луп, Shift — прыгнуть в него, правый клик — удалить" },
  { id: "jump", label: "BEAT JUMP", help: "Прыжок назад или вперёд на 1, 4, 16 или 32 доли" },
  { id: "slicer", label: "SLICER", help: "Участок трека делится на 8 шагов; пэд зацикливает свой шаг, пока зажат, не сбиваясь с бита" },
];

export const LOOP_SIZES = [1 / 8, 1 / 4, 1 / 2, 1, 2, 4, 8, 16];
export const JUMP_PADS = [-1, 1, -4, 4, -16, 16, -32, 32];
export const SLICE_STEPS = [1 / 4, 1 / 2, 1, 2];

/** Pad `i` pressed on `page`. */
export function padDown(deck: number, page: PadPage, i: number, shift: boolean) {
  switch (page) {
    case "cues":
      return api.deck(deck, { type: shift ? "hotCueDelete" : "hotCue", value: i });
    case "roll":
      return api.deck(deck, { type: "loopRoll", value: ROLL_SIZES[i] * (shift ? 0.75 : 1) });
    case "loop":
      return api.deck(deck, { type: "autoLoop", value: LOOP_SIZES[i] });
    case "saved":
      return api.deck(deck, { type: shift ? "savedLoopJump" : "savedLoop", value: i });
    case "jump":
      return api.deck(deck, { type: "beatJump", value: JUMP_PADS[i] });
    case "slicer":
      return api.deck(deck, { type: "slice", value: { index: i, beats: useStore.getState().deckUi[deck].sliceBeats } });
  }
}

/** Pad `i` released on the page it was pressed on. */
export function padUp(deck: number, page: PadPage, i: number) {
  switch (page) {
    case "cues":
      return api.deck(deck, { type: "hotCueRelease", value: i });
    case "roll":
    case "slicer":
      return api.deck(deck, { type: "loopRollEnd" });
  }
}

/** Slice of the 8 the track is in right now (the real position, under any slip). */
export function currentSlice(d: { position: number; slipPosition: number | null; bpm: number | null; firstBeat: number }, step: number) {
  const t = d.slipPosition ?? d.position;
  const beat = 60 / (d.bpm ?? 120);
  const b = (t - (d.bpm ? d.firstBeat : 0)) / beat + 1e-9;
  const span = step * 8;
  return Math.floor((b - Math.floor(b / span) * span) / step);
}
