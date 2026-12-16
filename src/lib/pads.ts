// Pad pages: what each of the 8 pads does on each page. Shared by the
// on-screen pads and the keyboard.
import { api } from "./api";
import { ROLL_SIZES } from "./format";
import { samplerPadDown, samplerPadUp } from "./sampler";
import { useStore, type PadPage } from "./store";

export const PAD_PAGES: { id: PadPage; label: string; help: string }[] = [
  { id: "cues", label: "HOT CUES", help: "Клик — поставить или вызвать, Shift / правый клик — удалить. В режиме SLIP играет, пока держишь" },
  { id: "cueloop", label: "CUE LOOP", help: "Пустой пэд — поставить хот-кью и сразу зациклить; полный — прыгнуть к кью и зациклить. Shift — луп, пока держишь, потом трек идёт с того места, где был бы" },
  { id: "keycue", label: "KEYCUE", help: "Каждый пэд запускает выбранный хот-кью в своей тональности (сдвиг в полутонах)" },
  { id: "roll", label: "LOOP ROLL", help: "Луп, пока пэд зажат; потом трек идёт с того места, где был бы. Shift — размер ¾" },
  { id: "loop", label: "LOOP", help: "Мгновенный луп заданной длины; повторный клик выключает" },
  { id: "saved", label: "SAVED LOOPS", help: "Пустой слот — сохранить текущий луп (или новый на 4 доли). Клик — взвести луп, Shift — прыгнуть в него, правый клик — удалить" },
  { id: "jump", label: "BEAT JUMP", help: "Прыжок назад или вперёд на 1, 4, 16 или 32 доли" },
  { id: "slicer", label: "SLICER", help: "Участок трека делится на 8 шагов; пэд зацикливает свой шаг, пока зажат, не сбиваясь с бита" },
  { id: "sampler", label: "SAMPLER", help: "Пэды активного банка сэмплера. Пустой пэд своего банка записывает с этой деки включённый луп или выбранное число долей. Shift — стоп" },
  { id: "user", label: "СВОИ", help: "Свои действия: каждый пэд выполняет скрипт. Правый клик по пэду — изменить" },
];

export const LOOP_SIZES = [1 / 8, 1 / 4, 1 / 2, 1, 2, 4, 8, 16];
export const JUMP_PADS = [-1, 1, -4, 4, -16, 16, -32, 32];
export const SLICE_STEPS = [1 / 4, 1 / 2, 1, 2];
export const CUE_LOOP_SIZES = [1, 2, 4, 8, 16];
/** Keycue pages: key shift of the first pad; the 8 pads go up a semitone each. */
export const KEYCUE_PAGES = [-11, -3, 5];

/** Pads held down whose release does something: a held cue loop, or the
 *  hot cue a Keycue pad started. */
const held = new Map<string, number>();

/** Pad `i` pressed on `page`. */
export function padDown(deck: number, page: PadPage, i: number, shift: boolean) {
  switch (page) {
    case "cues":
      return api.deck(deck, { type: shift ? "hotCueDelete" : "hotCue", value: i });
    case "cueloop": {
      const beats = useStore.getState().deckUi[deck].cueLoopBeats;
      if (shift) held.set(`${deck}:cueloop:${i}`, i);
      return api.deck(deck, { type: "cueLoop", value: { index: i, beats, hold: shift } });
    }
    case "keycue": {
      const ui = useStore.getState().deckUi[deck];
      held.set(`${deck}:keycue:${i}`, ui.keycueCue);
      api.deck(deck, { type: "setKeyShift", value: ui.keycueBase + i });
      return api.deck(deck, { type: "hotCue", value: ui.keycueCue });
    }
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
    case "sampler":
      return samplerPadDown(i, shift, deck);
    case "user":
      return api.controlPad(i, deck, true);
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
    case "sampler":
      return samplerPadUp(i);
    case "user":
      return api.controlPad(i, deck, false);
    case "cueloop":
    case "keycue": {
      const key = `${deck}:${page}:${i}`;
      const cue = held.get(key);
      if (cue === undefined) return;
      held.delete(key);
      return api.deck(deck, page === "cueloop" ? { type: "loopRollEnd" } : { type: "hotCueRelease", value: cue });
    }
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
