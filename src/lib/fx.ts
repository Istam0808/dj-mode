// Deck effects as the UI shows them. The engine (crates/dj-engine/src/fx.rs)
// keeps the same defaults and ranges.
import { api } from "./api";
import { beatsLabel } from "./format";
import type { ColorFx } from "./types";

/** A deck, or the master. */
export type FxTarget = number | "master";

export type FxKind =
  | "echo"
  | "reverb"
  | "flanger"
  | "phaser"
  | "cut"
  | "crush"
  | "brake"
  | "backspin"
  | "gate"
  | "pingPong"
  | "wah"
  | "pan"
  | "tape";

export const FX_SLOTS = 3;

/** One knob: a stepped value (in beats, or named by `labels`), or 0–1. */
export interface FxParam {
  label: string;
  steps?: number[];
  labels?: string[];
}

export interface FxDef {
  id: FxKind;
  label: string;
  help: string;
  params: [FxParam, FxParam | null];
  defaults: [number, number];
}

const LENGTH: FxParam = { label: "ДЛИНА", steps: [1 / 8, 1 / 4, 1 / 2, 3 / 4, 1, 2] };
const PERIOD: FxParam = { label: "ПЕРИОД", steps: [1, 2, 4, 8, 16, 32] };
const STRENGTH: FxParam = { label: "СИЛА" };

export const FX: FxDef[] = [
  { id: "echo", label: "ECHO", help: "Эхо в такт. После выключения повторы затухают сами", params: [STRENGTH, LENGTH], defaults: [0.5, 0.5] },
  { id: "reverb", label: "REVERB", help: "Реверберация. После выключения хвост затухает сам", params: [STRENGTH, { label: "ХВОСТ" }], defaults: [0.5, 0.6] },
  { id: "flanger", label: "FLANGER", help: "Фланжер, качается в такт", params: [STRENGTH, PERIOD], defaults: [0.6, 8] },
  { id: "phaser", label: "PHASER", help: "Фейзер, качается в такт", params: [STRENGTH, PERIOD], defaults: [0.6, 8] },
  { id: "cut", label: "CUT", help: "Гейт в такт: звук пропадает на вторую половину каждого шага", params: [STRENGTH, { label: "ШАГ", steps: [1 / 16, 1 / 8, 1 / 4, 1 / 2, 1] }], defaults: [1, 0.25] },
  { id: "crush", label: "CRUSH", help: "Перегруз и биткрашер", params: [{ label: "ДРАЙВ" }, { label: "КРАШ" }], defaults: [0.5, 0.4] },
  { id: "brake", label: "BRAKE", help: "Торможение пластинки до остановки; потом дека на паузе", params: [{ label: "ДЛИНА", steps: [1 / 4, 1 / 2, 1, 2, 4, 8] }, null], defaults: [2, 0] },
  { id: "backspin", label: "BACKSPIN", help: "Пластинку резко крутят назад до остановки; потом дека на паузе", params: [{ label: "ДЛИНА", steps: [1 / 4, 1 / 2, 1, 2, 4] }, null], defaults: [1, 0] },
  {
    id: "gate",
    label: "GATE",
    help: "Гейт по рисунку из шестнадцатых на такт: звук рубится в ритм",
    params: [STRENGTH, { label: "РИСУНОК", steps: [0, 1, 2, 3, 4, 5], labels: ["1", "2", "3", "4", "5", "6"] }],
    defaults: [1, 0],
  },
  { id: "pingPong", label: "PING PONG", help: "Эхо прыгает слева направо. После выключения повторы затухают сами", params: [STRENGTH, LENGTH], defaults: [0.5, 0.5] },
  { id: "wah", label: "WAH", help: "Автовау: фильтр качается в такт", params: [STRENGTH, PERIOD], defaults: [0.7, 2] },
  { id: "pan", label: "PAN", help: "Звук гуляет между левым и правым каналом в такт", params: [STRENGTH, PERIOD], defaults: [0.8, 1] },
  {
    id: "tape",
    label: "TAPE STOP",
    help: "Лента тормозит до полной остановки и стоит, пока эффект включён; после выключения разгоняется обратно",
    params: [{ label: "ДЛИНА", steps: [1 / 4, 1 / 2, 1, 2, 4, 8] }, null],
    defaults: [1, 0],
  },
];

/** Gate patterns, as the engine has them (`x` open). */
export const GATE_PATTERNS = ["x.x.x.x.x.x.x.x.", "xx.xx.xx.xx.xx.x", "xxx.xxx.xxx.x.x.", "x..x..x..x..x.x.", "xx..xx..xxx.x.x.", "x...x...x.x.xxxx"];

export const fxDef = (kind: FxKind | null) => FX.find((f) => f.id === kind) ?? null;

/** Effects a target can have: brake and backspin need a deck. */
export const TRANSPORT_FX: FxKind[] = ["brake", "backspin", "tape"];
export const fxChoices = (target: FxTarget) => (target === "master" ? FX.filter((f) => !TRANSPORT_FX.includes(f.id)) : FX);

export interface FxSlotUi {
  kind: FxKind | null;
  params: [number, number];
}

export const DEFAULT_FX: FxKind[] = ["echo", "reverb", "flanger"];
export const DEFAULT_MASTER_FX: FxKind[] = ["echo", "reverb", "cut"];

export function defaultSlots(kinds = DEFAULT_FX): FxSlotUi[] {
  return kinds.map((kind) => ({ kind, params: [...fxDef(kind)!.defaults] as [number, number] }));
}

export type FxAction =
  | { type: "setFx"; value: { slot: number; kind: FxKind | null } }
  | { type: "setFxOn"; value: { slot: number; on: boolean } }
  | { type: "setFxParam"; value: { slot: number; index: number; value: number } };

/** Send an FX change to a deck or to the master. */
export function sendFx(target: FxTarget, a: FxAction) {
  if (target !== "master") return api.deck(target, a);
  switch (a.type) {
    case "setFx":
      return api.mixer({ type: "masterFx", value: a.value });
    case "setFxOn":
      return api.mixer({ type: "masterFxOn", value: a.value });
    case "setFxParam":
      return api.mixer({ type: "masterFxParam", value: a.value });
  }
}

export const COLOR_FX: { id: ColorFx; label: string; help: string }[] = [
  { id: "filter", label: "FILTER", help: "Фильтр: влево — убирает верха (ФНЧ), вправо — убирает низы (ФВЧ)" },
  { id: "echo", label: "ECHO", help: "Даб-эхо на ¾ доли: чем дальше ручка, тем больше эха; влево — повторы темнее, вправо — тоньше. Хвост затухает сам" },
  { id: "space", label: "SPACE", help: "Реверберация: чем дальше ручка, тем больше зала; влево — глуше, вправо — звонче. Хвост затухает сам" },
  { id: "noise", label: "NOISE", help: "Шум поверх трека: влево — низкий гул, вправо — шипение" },
  { id: "crush", label: "CRUSH", help: "Биткрашер: чем дальше ручка, тем грубее звук; влево — темнее, вправо — тоньше" },
  { id: "jet", label: "JET", help: "Фланжер вручную: поворот ручки — «самолёт»; влево — полый звук, вправо — металлический" },
  { id: "roll", label: "ROLL", help: "Луп-ролл: чем дальше ручка (в любую сторону), тем короче луп — от доли до 1/16; в центре трек идёт дальше, как будто ролла не было" },
  { id: "pitch", label: "PITCH", help: "Тональность без смены темпа: влево ниже, вправо выше, до октавы" },
];

export const colorFxDef = (id: ColorFx) => COLOR_FX.find((c) => c.id === id) ?? COLOR_FX[0];

/** Mix FX: what each does to the deck being faded out. */
export const MIX_FX: { id: ColorFx; label: string; help: string }[] = [
  { id: "filter", label: "FILTER", help: "Уходящая дека теряет низы: фильтр поднимается вместе с кроссфейдером" },
  { id: "echo", label: "ECHO", help: "Уходящая дека тонет в эхе; повторы звучат и после того, как дека выведена" },
  { id: "space", label: "SPACE", help: "Уходящая дека растворяется в реверберации; хвост остаётся после вывода" },
  { id: "noise", label: "NOISE", help: "Уходящую деку накрывает шипение" },
  { id: "crush", label: "CRUSH", help: "Уходящая дека крошится в биткрашере" },
  { id: "jet", label: "JET", help: "Уходящая дека улетает «самолётом»" },
  { id: "roll", label: "ROLL", help: "Уходящая дека заикается всё более короткими лупами; вернёте кроссфейдер — играет дальше вовремя" },
  { id: "pitch", label: "PITCH", help: "Уходящая дека уезжает вниз по тональности, до октавы; темп не меняется" },
];

/** Text under a knob: the step's name or length in beats, or the param's name. */
export function paramText(p: FxParam, v: number) {
  if (p.labels && p.steps) return p.labels[Math.max(0, p.steps.findIndex((s) => Math.abs(s - v) < 1e-6))] ?? p.label;
  return p.steps ? beatsLabel(v) : p.label;
}

export interface FxPreset {
  name: string;
  slots: FxSlotUi[];
}

/** Put a preset into a deck's or the master's slots. */
export function presetSlots(target: FxTarget, p: FxPreset): FxSlotUi[] {
  return Array.from({ length: FX_SLOTS }, (_, i) => {
    const s = p.slots[i];
    const def = s?.kind ? fxDef(s.kind) : null;
    if (!s || !def || (target === "master" && TRANSPORT_FX.includes(def.id))) return { kind: null, params: [0, 0] };
    return { kind: def.id, params: [...s.params] as [number, number] };
  });
}

/** Send a deck's or the master's whole FX setup to the engine (at start-up). */
export function syncFx(target: FxTarget, slots: FxSlotUi[]) {
  slots.forEach((s, slot) => {
    sendFx(target, { type: "setFx", value: { slot, kind: s.kind } });
    s.params.forEach((value, index) => {
      if (s.kind) sendFx(target, { type: "setFxParam", value: { slot, index, value } });
    });
  });
}
