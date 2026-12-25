// Words and rules for the optional model, and for the stems on a deck (no
// Tauri here: tested in Node).
import { tracksLabel } from "./format.ts";
import type { NeuralId, NeuralModel, NeuralPhase, NeuralStatus, StemsEvent, StemsMode } from "./types";

/** Longer tracks keep the ordinary stems (as in the engine's vocal.rs). */
export const VOCAL_MAX_SECS = 12 * 60;

/** What the voices kept on disk may take, GB. */
export const CACHE_GB = [1, 2, 5, 10, 20];

/** "79 МБ", "1,2 ГБ". */
export function sizeText(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1).replace(".", ",").replace(",0", "")} ГБ`;
  const mb = Math.round(bytes / 1e6);
  return bytes > 0 && mb === 0 ? "меньше 1 МБ" : `${mb} МБ`;
}

/** Downloaded, 0 … 100. All of it only when all of it is here. */
export function share(m: Pick<NeuralModel, "done" | "size">): number {
  return m.size > 0 ? Math.min(100, Math.max(0, Math.floor((m.done / m.size) * 100))) : 0;
}

/** "Скачивается: 43 % (34 из 79 МБ)". */
export function progressText(m: Pick<NeuralModel, "done" | "size">): string {
  return `Скачивается: ${share(m)} % (${Math.floor(Math.min(m.done, m.size) / 1e6)} из ${sizeText(m.size)})`;
}

/** On the button: a download stopped half way goes on from there. */
export function downloadLabel(m: Pick<NeuralModel, "done" | "size">): string {
  return m.done > 0 && m.done < m.size ? `Скачать остальное (${sizeText(m.size - m.done)})` : `Скачать (${sizeText(m.size)})`;
}

/** Whose it is, under what licence, how big, and where it comes from. */
export function factsText(m: Pick<NeuralModel, "name" | "licence" | "size" | "page">): string {
  const site = /^https?:\/\/([^/]+)/.exec(m.page)?.[1];
  return [m.name, `лицензия ${m.licence}`, sizeText(m.size), site].filter(Boolean).join(" · ");
}

export type NeuralAction = "download" | "files" | "page" | "cancel" | "remove";

/** What can be done with a model now. A part of it takes room as well. */
export function actionsOf({ phase, done }: { phase: NeuralPhase; done: number }): NeuralAction[] {
  switch (phase) {
    case "absent":
    case "error":
      return done > 0 ? ["download", "files", "page", "remove"] : ["download", "files", "page"];
    case "downloading":
      return ["cancel"];
    // (Under a second: nothing to stop.)
    case "checking":
      return [];
    case "ready":
      return ["remove"];
  }
}

/** Asked before deleting: the voices it made go with it. */
export function removeQuestion(phase: NeuralPhase, cacheBytes: number): string {
  const voices = cacheBytes > 0 ? " Готовый вокал всех треков тоже удалится." : "";
  return phase === "ready"
    ? `Удалить модель?${voices} Новые треки будут играть с обычными стемами, а модель можно скачать снова.`
    : `Удалить скачанное?${voices} Модель можно скачать снова.`;
}

/** Asked before keeping less than now, when voices would go for it; null:
 * all of them stay. */
export function limitQuestion(gb: number, { settings, cacheBytes }: Pick<NeuralStatus, "settings" | "cacheBytes">): string | null {
  const over = cacheBytes - gb * 1e9;
  if (gb >= settings.cacheGb || over <= 0) return null;
  return `Хранить не больше ${gb} ГБ? Лишний готовый вокал (${sizeText(over)}) удалится, первым — у треков, которые давно не играли. Его придётся готовить заново. Сами треки останутся.`;
}

/** The clean voice can be made: its model is here, and it is switched on. */
export function vocalOn(s: NeuralStatus | null): boolean {
  return !!s?.settings.vocal && s.models.some((m) => m.id === "vocal" && m.phase === "ready");
}

/** What a model is for: the name of its card. */
const PURPOSE: Record<NeuralId, string> = { vocal: "Чистый вокал" };

export interface News {
  text: string;
  /** What to do about it is in the settings. */
  settings: boolean;
}

/** Worth saying in the window, whatever is open: a download has ended, well
 * or not. Not what was so when the app started. The card's own words do not
 * say what they are about: here they have to. */
export function newsOf(was: NeuralStatus | null, now: NeuralStatus, stemsOff: boolean): News[] {
  if (!was) return [];
  return now.models.flatMap((m): News[] => {
    const before = was.models.find((x) => x.id === m.id)?.phase;
    if (!before || before === m.phase) return [];
    if (m.phase === "error") {
      const why = m.message ?? "С моделью что-то не так.";
      return [{ text: `${PURPOSE[m.id]}: ${why.charAt(0).toLowerCase()}${why.slice(1)}`, settings: true }];
    }
    if (m.phase !== "ready" || !now.settings.vocal) return [];
    return stemsOff
      ? [{ text: "Модель на месте. Стемы выключены — включите их в настройках, чтобы чистый вокал работал", settings: true }]
      : [{ text: "Модель на месте: чистый вокал включён", settings: false }];
  });
}

/** "Готовлю вокал: 3 из 12 — Название": the one being made now. */
export function prepareText(p: NonNullable<NeuralStatus["prepare"]>): string {
  return `Готовлю вокал: ${prepareAt(p)} из ${p.total}${p.title ? ` — ${p.title}` : ""}`;
}

/** Which one is being made; `done` are behind it. */
export const prepareAt = (p: { done: number; total: number }) => Math.min(p.done + 1, p.total);

/** What the menu of these tracks says; `secs`: how long each of them is. */
export function prepareMenu(secs: number[]): { hint?: string; disabled: boolean } {
  if (secs.length && secs.every((d) => d > VOCAL_MAX_SECS)) return { hint: "> 12 мин", disabled: true };
  return { hint: secs.length > 1 ? String(secs.length) : undefined, disabled: !secs.length };
}

/** What a voice takes on disk, roughly: 15 to 25 MB a track. */
const BYTES_A_MINUTE = 5e6;
const BYTES_A_TRACK = 20e6;

/** The word on starting: how many, which not, and whether there is room on
 * disk. The app makes it by deleting the voices not used for longest, and
 * stops before it comes to the ones just made, which may be an hour from now.
 * (Some of these may be there already: that is not known here.) */
export function prepareNote(secs: number[], { settings: { cacheGb }, cacheBytes, prepare }: Pick<NeuralStatus, "settings" | "cacheBytes" | "prepare">): News {
  const fit = secs.filter((d) => d <= VOCAL_MAX_SECS);
  const long = secs.length - fit.length;
  // (Picked while others are being made: they go after those.)
  const waiting = prepare ? (prepare.total - prepare.done) * BYTES_A_TRACK : 0;
  const bytes = (fit.reduce((a, d) => a + d, 0) / 60) * BYTES_A_MINUTE + waiting;
  const start = `Готовлю чистый вокал: ${tracksLabel(fit.length)}${long ? ` (длиннее 12 минут — пропускаю: ${long})` : ""}`;
  const room = cacheGb * 1e9;
  if (cacheBytes + bytes <= room) return { text: start, settings: false };
  const [all, old] = [bytes > room, cacheBytes > 0];
  const what = !old ? "Все могут не поместиться" : all ? "Все могут не поместиться, а готовый раньше вокал — удалиться" : "Места может не хватить, тогда готовый раньше вокал начнёт удаляться";
  return { text: `${start}. ${what}: сейчас хранится не больше ${cacheGb} ГБ, это меняется в настройках`, settings: true };
}

// ------------------------------------------------------- stems on a deck --

export interface DeckStems {
  loaded: boolean;
  /** The engine has the parts. */
  ready: boolean;
  /** Of the track, seconds. */
  duration: number;
  mode: StemsMode;
  /** The latest word on splitting this very track. */
  said: Pick<StemsEvent, "state" | "progress" | "neural"> | null;
  /** The network is on (`vocalOn`). */
  network: boolean;
}

export interface StemsLook {
  long: boolean;
  /** Being split, or the voice being refined: how far, 0 … 1. */
  progress: number | null;
  /** The voice's sign: the network is at it, or it is the network's. */
  voice: "refining" | "neural" | null;
  title: string;
}

const HOW = "Щелчок — убрать или вернуть, Shift+щелчок — только этот, колесо — громкость";

export function stemsLook({ loaded, ready, duration, mode, said, network }: DeckStems): StemsLook {
  const long = said?.state === "long";
  const working = !ready && said?.state === "working";
  const voice = !ready ? null : said?.state === "refining" ? "refining" : said?.neural ? "neural" : null;
  const progress = working || voice === "refining" ? (said?.progress ?? 0) : null;
  const pct = `${Math.round((progress ?? 0) * 100)} %`;
  const title = long
    ? "Трек длиннее 20 минут: на стемы не делится"
    : working
      ? `Стемы готовятся… ${pct}`
      : !ready && loaded
        ? mode === "demand"
          ? "Стемы приготовятся по первому нажатию"
          : "Стемы ещё не готовы"
        : voice === "refining"
          ? `Обычные стемы готовы, нейросеть чистит вокал… ${pct}\n${HOW}`
          : voice === "neural"
            ? `Вокал выделен нейросетью: если его убрать, голос станет намного тише, но не исчезнет совсем\n${HOW}`
            : ready && network && duration > VOCAL_MAX_SECS
              ? `Трек длиннее 12 минут: вокал выделен без нейросети\n${HOW}`
              : HOW;
  return { long, progress, voice, title };
}
