// Deck effects as the UI shows them. The engine (crates/dj-engine/src/fx.rs)
// keeps the same defaults and ranges.
import { api } from "./api";
import { beatsLabel } from "./format";

export type FxKind = "echo" | "reverb" | "flanger" | "phaser" | "cut" | "crush" | "brake" | "backspin";

export const FX_SLOTS = 3;

/** One knob: a stepped value in beats, or 0–1. */
export interface FxParam {
  label: string;
  steps?: number[];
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
];

export const fxDef = (kind: FxKind | null) => FX.find((f) => f.id === kind) ?? null;

export interface FxSlotUi {
  kind: FxKind | null;
  params: [number, number];
}

export const DEFAULT_FX: FxKind[] = ["echo", "reverb", "flanger"];

export function defaultSlots(): FxSlotUi[] {
  return DEFAULT_FX.map((kind) => ({ kind, params: [...fxDef(kind)!.defaults] as [number, number] }));
}

/** Text under a knob: the step in beats, or the param's name. */
export function paramText(p: FxParam, v: number) {
  return p.steps ? beatsLabel(v) : p.label;
}

/** Send a deck's whole FX setup to the engine (at start-up). */
export function syncFx(deck: number, slots: FxSlotUi[]) {
  slots.forEach((s, slot) => {
    api.deck(deck, { type: "setFx", value: { slot, kind: s.kind } });
    s.params.forEach((value, index) => {
      if (s.kind) api.deck(deck, { type: "setFxParam", value: { slot, index, value } });
    });
  });
}
