// Playing and filling sampler pads; shared by the sampler panel and the
// decks' SAMPLER pad page.
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "./api";
import { DECK_NAMES, useStore } from "./store";
import type { RecordSource, SampleMode, Trigger } from "./types";

export const SAMPLER_PADS = 8;
export const REC_BEATS = [1, 2, 4, 8, 16];
export const AUDIO_EXTENSIONS = ["mp3", "wav", "wave", "flac", "ogg", "oga", "opus", "m4a", "mp4", "webm", "mkv", "mka", "aac", "aif", "aiff", "aifc", "caf"];

export const MODES: { id: SampleMode; label: string; help: string }[] = [
  { id: "drop", label: "DROP", help: "Играет один раз, со своей скоростью" },
  { id: "loop", label: "LOOP", help: "Повторяется; подстраивается под темп и долю играющей деки" },
];

export const TRIGGERS: { id: Trigger; label: string; help: string }[] = [
  { id: "stutter", label: "ЗАНОВО", help: "Каждое нажатие запускает с начала" },
  { id: "onOff", label: "ВКЛ/ВЫКЛ", help: "Нажатие запускает, следующее останавливает" },
  { id: "hold", label: "ДЕРЖАТЬ", help: "Играет, пока пэд зажат" },
  { id: "unmute", label: "ПРИГЛУШ.", help: "Идёт беззвучно в такт и слышен, пока пэд зажат" },
];

export const triggerLabel = (t: Trigger) => TRIGGERS.find((x) => x.id === t)?.label ?? "";

/** The active bank, if the sampler state has arrived. */
export function activeBank() {
  const s = useStore.getState().sampler;
  return s ? { index: s.active, bank: s.banks[s.active] } : null;
}

/** Pick an audio file for `pad` of `bank`. */
export async function chooseFile(bank: number, pad: number) {
  const path = await open({ multiple: false, directory: false, filters: [{ name: "Аудио", extensions: AUDIO_EXTENSIONS }] });
  if (typeof path === "string") assign(bank, pad, path);
}

export function assign(bank: number, pad: number, path: string) {
  api.samplerAssign(bank, pad, path).catch((e) => useStore.getState().notify(String(e)));
}

/** Record onto `pad` of the active bank. From a deck: its loop, or the
 *  chosen number of beats from the playhead; from the master: that many
 *  beats from the next beat; from the microphone: that many beats, now. */
export function record(source: RecordSource, pad: number) {
  const a = activeBank();
  if (!a || a.bank.builtIn) return;
  const beats = useStore.getState().samplerUi.recBeats;
  api.samplerRecord(a.index, pad, source, beats).catch((e) => useStore.getState().notify(String(e)));
}

export const LIVE_SOURCES: { id: "master" | "mic"; label: string; help: string }[] = [
  { id: "master", label: "С МАСТЕРА", help: "То, что слышит зал (с мастер-эффектами), ровно столько долей — со следующей доли" },
  { id: "mic", label: "С МИКРОФОНА", help: "С микрофона или линейного входа по умолчанию, столько долей в текущем темпе — сразу" },
];

/** Pad pressed. An empty pad of the user's bank asks for a file, or (from a
 *  deck's pads) records from that deck. Shift stops. */
export function samplerPadDown(pad: number, shift: boolean, deck?: number) {
  const a = activeBank();
  if (!a) return;
  const p = a.bank.pads[pad];
  if (shift) return api.sampler({ type: "stop", value: pad });
  const armed = useStore.getState().samplerUi.arm;
  if (armed && !a.bank.builtIn) {
    useStore.getState().setSamplerUi({ arm: null });
    return record({ type: armed }, pad);
  }
  if (!p) {
    if (a.bank.builtIn) return;
    if (deck !== undefined) return record({ type: "deck", value: deck }, pad);
    return void chooseFile(a.index, pad);
  }
  if (p.missing) return useStore.getState().notify("Файл сэмпла не найден — перетащите на пэд другой");
  api.sampler({ type: "padDown", value: pad });
}

export function samplerPadUp(pad: number) {
  api.sampler({ type: "padUp", value: pad });
}

/** Tooltip for an empty pad. */
export function emptyPadHelp(builtIn: boolean, deck?: number) {
  if (builtIn) return "Пусто";
  if (deck === undefined) return "Пустой пэд: клик — выбрать файл, или перетащите сюда трек из списка";
  return `Записать сюда с деки ${DECK_NAMES[deck]}: включённый луп или несколько долей от текущей`;
}

/** A track or file dropped at `el`: if that is a sampler pad, put it there. */
export function dropOnSamplerPad(el: Element | null | undefined, path: string): boolean {
  const pad = el?.closest("[data-sampler-pad]")?.getAttribute("data-sampler-pad");
  if (pad == null) return false;
  const a = activeBank();
  if (!a) return true;
  if (a.bank.builtIn) {
    useStore.getState().notify("Встроенный банк не меняется — выберите или создайте свой банк");
    return true;
  }
  assign(a.index, Number(pad), path);
  return true;
}
