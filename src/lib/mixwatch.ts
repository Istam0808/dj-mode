// The mix being planned: from the deck playing out into the next one, as
// the planner (mix_pair) works it out. Asked again when something that
// changes it changes (a load, an analysis, a grid, the pair, the tempo or
// key heard, B's cue, Automix, an editor closing), never per frame. Started from
// App.tsx (not store.ts: this module reads the store); the decks read useMix.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { inBlend, mixPair } from "./mixTiming";
import { heardOn } from "./picks";
import { live, shownDecks, useStore, type DeckInfo } from "./store";
import type { DeckLoadedEvent, Heard, MixAdvice } from "./types";

interface MixState {
  /** The deck mixed from, and into (none: the plan is for a track like A's). */
  from: number | null;
  to: number | null;
  advice: MixAdvice | null;
}

export const useMix = create<MixState>()(() => ({ from: null, to: null, advice: null }));

/** Decks in the order tracks went on them, the latest last. */
let loadOrder: number[] = [];
let timer = 0;
let seq = 0;
/** What was asked last, to see when it changes (`cue`: B's, rounded). */
let asked: { from: number; to: number | null; heard: Heard; cue: number | null } | null = null;
/** The decks and tracks the plan in useMix is for. */
let held: { from: number; to: number | null; ids: string } | null = null;
/** The plan the playhead ran past (asked again once). */
let passed = "";

/** The track a deck holds, as the engine has it (0: none). The store keeps
 * an ejected track's info (eject sends no event), so it alone is not enough. */
function heldTrack(deck: number): number {
  const id = useStore.getState().decks[deck]?.trackId ?? 0;
  const d = live.status?.decks[deck];
  return d?.loaded && d.trackId === id ? id : 0;
}

/** B's cue to 0.05 s: moved by hand, it drops the planned entry (D5). */
function cueOf(deck: number | null): number | null {
  const d = deck == null ? null : live.status?.decks[deck];
  return d?.loaded ? Math.round(d.cue * 20) : null;
}

function pair() {
  const st = useStore.getState();
  const snap = live.status;
  const decks = st.decks.map((d, i) => {
    const loaded = heldTrack(i) !== 0;
    return {
      loaded,
      playing: !!snap?.decks[i]?.playing,
      outGain: snap?.decks[i]?.outGain ?? 0,
      analysed: loaded && !!d.meta && !d.loading && !d.analyzing,
    };
  });
  const am = st.automix;
  return mixPair(decks, shownDecks(st.fourDecks), loadOrder, am && { on: am.on, deck: am.deck });
}

function idsOf(from: number, to: number | null): string {
  return `${heldTrack(from)}>${to == null ? "-" : heldTrack(to)}`;
}

/** A plays at or in the blend: the plan is being played, B may play too.
 * Asking now would only plan a later mix, so the plan and pair stay (only
 * other decks or tracks ask again). */
function underWay(): boolean {
  const a = useMix.getState().advice;
  if (!a || !held || held.ids !== idsOf(held.from, held.to)) return false;
  const d = live.status?.decks[held.from];
  return !!d?.playing && inBlend(a, d.position);
}

/** Ask the planner soon (what else comes up by then is asked with it). */
export function refreshMix() {
  if (!timer) timer = window.setTimeout(ask, 250);
}

function ask() {
  timer = 0;
  if (underWay()) return;
  const p = pair();
  const my = ++seq;
  if (!p) {
    asked = held = null;
    const m = useMix.getState();
    if (m.from !== null || m.to !== null || m.advice) useMix.setState({ from: null, to: null, advice: null });
    return;
  }
  const heard = heardOn(p.from);
  asked = { ...p, heard, cue: cueOf(p.to) };
  const ids = idsOf(p.from, p.to);
  if (!held || held.from !== p.from || held.to !== p.to || held.ids !== ids) {
    // Other decks or tracks: the plan shown is not theirs.
    held = { from: p.from, to: p.to, ids };
    useMix.setState({ from: p.from, to: p.to, advice: null });
  }
  api.mixPair(p.from, p.to, heard).then(
    (advice) => {
      if (my === seq) useMix.setState({ advice });
    },
    () => {
      if (my === seq) useMix.setState({ advice: null });
    },
  );
}

/** A deck's track, analysis, grid or key changed. */
const deckMoved = (d: DeckInfo, w: DeckInfo | undefined) =>
  !w ||
  d.trackId !== w.trackId ||
  d.meta?.path !== w.meta?.path ||
  d.loading !== w.loading ||
  d.analyzing !== w.analyzing ||
  d.bpm !== w.bpm ||
  d.firstBeat !== w.firstBeat ||
  d.anchors !== w.anchors ||
  d.structure !== w.structure ||
  d.camelot !== w.camelot;

const moved = (a: Heard, b: Heard) =>
  a.camelot !== b.camelot || (a.bpm == null) !== (b.bpm == null) || (a.bpm != null && b.bpm != null && Math.abs(a.bpm - b.bpm) >= 0.0999);

/** Once a second: the pair and its tracks (an eject), the tempo and key
 * heard, B's cue, the playhead past the mix. */
function check() {
  const p = pair();
  if ((p?.from ?? null) !== (asked?.from ?? null) || (p?.to ?? null) !== (asked?.to ?? null)) return refreshMix();
  if (!p || !asked) return;
  if (held && held.ids !== idsOf(held.from, held.to)) return refreshMix();
  if (moved(heardOn(p.from), asked.heard) || cueOf(p.to) !== asked.cue) return refreshMix();
  // No one mixed, or a seek past it: plan again from where the playhead is.
  const a = useMix.getState().advice;
  const d = held && live.status?.decks[held.from];
  const key = a ? `${a.from}|${a.outAt}|${a.len}` : "";
  if (a && d && key !== passed && d.position >= a.outAt + a.len) {
    passed = key;
    refreshMix();
  }
}

/** Start watching; once, when the window starts. */
export function startMixwatch(): () => void {
  const offs = [
    listen<DeckLoadedEvent>("deck-loaded", (e) => {
      loadOrder = [...loadOrder.filter((d) => d !== e.payload.deck), e.payload.deck];
      refreshMix();
    }),
    listen("deck-analyzed", () => refreshMix()),
    listen("deck-grid", () => refreshMix()),
    listen("automix", () => refreshMix()),
  ];
  // The store catches what the events above set once it is set (the
  // analysis lands after its waveform arrives) and the deck count. Only
  // what the plan hangs on counts: library updates replace `decks` a few
  // times a second while a folder is analysed.
  let prev = useStore.getState();
  const offStore = useStore.subscribe((s) => {
    const was = prev;
    prev = s;
    // An editor closed: Mix points, cues or the grid may have moved.
    if ((s.decks !== was.decks && s.decks.some((d, i) => deckMoved(d, was.decks[i]))) || s.automix !== was.automix || s.fourDecks !== was.fourDecks || (was.editing && !s.editing)) {
      refreshMix();
    }
  });
  const tick = window.setInterval(check, 1000);
  refreshMix();
  return () => {
    offStore();
    window.clearInterval(tick);
    window.clearTimeout(timer);
    timer = 0;
    seq++;
    offs.forEach((off) => off.then((f) => f()));
  };
}
