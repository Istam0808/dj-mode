// What to play next, worked out in the background for the deck the music
// comes from: picks from the library and, once its track plays, similar
// tracks from the open catalogue (tempo and key heard from previews).
// Started from App.tsx (not store.ts: this module reads the store).
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { formatTime, pitchSemitones, shiftedKey } from "./format";
import { adviceLine, barsLabel, LATE_SECS, nextStart, whyText } from "./mixTiming";
import { DECK_NAMES, shownDecks, useStore } from "./store";
import { heardBpm, leadDeck, shouldAsk } from "./suggest";
import { useTrackLinks, watchTrackLinks } from "./trackLinks";
import type { MixAdvice, Mood, OnlineTracks, Pick } from "./types";

export const WEB_KEY = "djmode.suggest.web";
export const PREVIEWS_KEY = "djmode.suggest.previews";
export const NEXT_KEY = "djmode.next.show";
const MOOD_KEY = "djmode.suggest.mood";

/** The catalogue's answer for one deck. */
export interface OnlineState {
  /** "artist|title" asked about. */
  key: string;
  bpm: number | null;
  camelot: string | null;
  seq: number;
  loading: boolean;
  /** Previews heard so far. */
  progress: { done: number; total: number } | null;
  data: OnlineTracks | null;
  error: string | null;
}

/** When to mix from a deck's track into library files, by path (null:
 * the file has no analysis). */
export interface PlanSet {
  /** The deck's track they are for. */
  track: string;
  /** What else they hang on (planSoft). */
  soft: string;
  by: Record<string, MixAdvice | null>;
  /** The soonest start (s in A) still ahead when they came: once the
   * playhead reaches it, they are asked again. */
  next: number | null;
}

interface PicksState {
  /** The deck the music comes from. */
  lead: number | null;
  /** The lead's track (picks are for it). */
  leadPath: string | null;
  /** The best picks from the library for the lead, and how many there were. */
  local: Pick[];
  localCount: number;
  online: Record<number, OnlineState>;
  plans: Record<number, PlanSet>;
  /** The track for which "Дальше" was hidden. */
  hiddenFor: string | null;
  web: boolean;
  previews: boolean;
  showNext: boolean;
}

export const usePicks = create<PicksState>()(() => ({
  lead: null,
  leadPath: null,
  local: [],
  localCount: 0,
  online: {},
  plans: {},
  hiddenFor: null,
  web: localStorage.getItem(WEB_KEY) !== "0",
  previews: localStorage.getItem(PREVIEWS_KEY) !== "0",
  showNext: localStorage.getItem(NEXT_KEY) !== "0",
}));

/** Turn a setting on or off (kept in this window's storage). */
export function setPicksSetting(key: "web" | "previews" | "showNext", on: boolean) {
  const store = { web: WEB_KEY, previews: PREVIEWS_KEY, showNext: NEXT_KEY }[key];
  localStorage.setItem(store, on ? "1" : "0");
  usePicks.setState({ [key]: on } as Partial<PicksState>);
  if (key === "previews") {
    // Another kind of answer: ask again.
    usePicks.setState({ online: {} });
  }
  tick();
}

/** The tempo and key a deck is heard at. */
export function heardOn(deck: number): { bpm: number | null; camelot: string | null } {
  const st = useStore.getState();
  const info = st.decks[deck];
  const snap = st.status?.decks[deck];
  return {
    bpm: heardBpm(info?.bpm ?? null, snap?.tempo ?? 0),
    camelot: shiftedKey(info?.camelot, pitchSemitones(snap))?.camelot ?? info?.camelot ?? null,
  };
}

function songOf(deck: number): { artist: string; title: string; key: string } | null {
  const meta = useStore.getState().decks[deck]?.meta;
  if (!meta) return null;
  const artist = meta.artist.trim();
  const title = meta.title.trim();
  if (!artist && !title) return null;
  return { artist, title, key: `${artist}|${title}` };
}

function putOnline(deck: number, o: OnlineState | null) {
  usePicks.setState((s) => {
    const online = { ...s.online };
    if (o) online[deck] = o;
    else delete online[deck];
    return { online };
  });
}

let seq = 0;

/** Ask the catalogue about a deck's track, unless the answer in hand is
 * still good (`force`: ask anyway, as "Ещё раз"). */
function ask(deck: number, force = false) {
  const p = usePicks.getState();
  if (!p.web) return;
  const song = songOf(deck);
  if (!song) return;
  const h = heardOn(deck);
  const prev = p.online[deck] ?? null;
  const next = { key: song.key, bpm: h.bpm, camelot: h.camelot };
  if (!force && prev && (prev.loading || !prev.error) && !shouldAsk(prev, next)) return;
  if (!force && prev?.error && prev.key === song.key) return;
  const my = ++seq;
  const same = prev?.key === song.key;
  putOnline(deck, { ...next, seq: my, loading: true, progress: same ? prev.progress : null, data: same ? prev.data : null, error: null });
  api.suggestOnline(song.artist, song.title, h.bpm, h.camelot, p.previews).then(
    (data) => {
      const now = usePicks.getState().online[deck];
      if (now?.seq === my) putOnline(deck, { ...now, loading: false, progress: null, data });
    },
    (e) => {
      const now = usePicks.getState().online[deck];
      if (now?.seq === my) putOnline(deck, { ...now, loading: false, progress: null, error: String(e) });
    },
  );
}

/** Decks a view wants the catalogue's answer for (the picks panel). */
const wanted = new Set<number>();

/** A view shows this deck's online picks: ask now if needed. */
export function wantOnline(deck: number) {
  wanted.add(deck);
  ask(deck);
}

/** The view is gone. */
export function unwantOnline(deck: number) {
  wanted.delete(deck);
}

/** "Ещё раз". */
export function retryOnline(deck: number) {
  ask(deck, true);
}

// ----------------------------------------------------------- mix timing --

/** Bumped when an editor closes: Mix points or the grid may have moved. */
let planEpoch = 0;
/** Per deck, bumped when the playhead reaches a planned start: the planner
 * then plans from where the playhead is. */
const planPass: Record<number, number> = {};
/** Decks a view shows plans for besides the lead's (the picks panel). */
const planViews = new Set<number>();
const planTimers: Record<number, number> = {};
const planWant: Record<number, Set<string>> = {};
/** The latest question per deck and every path asked with it. */
const planAsked: Record<number, { mark: string; paths: Set<string> }> = {};

/** What a deck's plans hang on besides its track: how it is heard, its
 * bars, the Automix settings, edits, the playhead passing a start. */
function planSoft(deck: number): string {
  const st = useStore.getState();
  const s = st.decks[deck]?.structure;
  const am = st.automix;
  const h = heardOn(deck);
  const bars = s ? [s.firstBar, s.lastBar, s.mainAt, s.outroAt, s.phrases.length].join(",") : "-";
  const set = am ? [am.on, am.settings.mode, am.settings.beats, am.settings.fadeSecs, am.settings.phrases, am.settings.fit].join(",") : "-";
  return `${h.bpm}|${h.camelot}|${bars}|${set}|${planEpoch}|${planPass[deck] ?? 0}`;
}

/** Where a deck's playhead is (as the window last heard). */
const posOf = (deck: number) => useStore.getState().status?.decks[deck]?.position ?? 0;

/** A view shows this deck's plans (the lead's are always kept up). */
export function wantPlans(deck: number) {
  planViews.add(deck);
}

/** The view is gone: its deck's plans are no longer asked again. */
export function unwantPlans(deck: number) {
  planViews.delete(deck);
  if (deck === usePicks.getState().lead) return;
  window.clearTimeout(planTimers[deck]);
  delete planTimers[deck];
  delete planWant[deck];
}

function putPlans(deck: number, set: PlanSet | null) {
  usePicks.setState((s) => {
    const plans = { ...s.plans };
    if (set) plans[deck] = set;
    else delete plans[deck];
    return { plans };
  });
}

/** Work out when to mix from `deck` into these files: a moment later, with
 * whatever else is asked by then. */
export function askPlans(deck: number, paths: string[]) {
  if (!paths.length) return;
  const want = (planWant[deck] ??= new Set());
  paths.forEach((p) => want.add(p));
  window.clearTimeout(planTimers[deck]);
  planTimers[deck] = window.setTimeout(() => sendPlans(deck), 300);
}

function sendPlans(deck: number) {
  const want = [...(planWant[deck] ?? [])];
  delete planWant[deck];
  delete planTimers[deck];
  const track = useStore.getState().decks[deck]?.meta?.path;
  if (!track) return;
  const soft = planSoft(deck);
  const mark = `${track}\n${soft}`;
  const cur = usePicks.getState().plans[deck];
  const same = cur?.track === track ? cur : null;
  // Another track: its plans are not these. Otherwise the old ones show
  // until the new ones come.
  if (!same) putPlans(deck, { track, soft, by: {}, next: null });
  const fresh = same?.soft === soft;
  // Something moved: the plans in hand are asked again too (up to 30).
  const all = fresh ? want : [...new Set([...want, ...Object.keys(same?.by ?? {})])];
  const asked = planAsked[deck]?.mark === mark ? planAsked[deck].paths : null;
  const ask = all.filter((p) => !(fresh && same && p in same.by) && !asked?.has(p)).slice(0, 30);
  if (!ask.length) return;
  if (!asked) planAsked[deck] = { mark, paths: new Set() };
  ask.forEach((p) => planAsked[deck].paths.add(p));
  // The planner plans from where the playhead is now.
  const at = posOf(deck);
  api.mixPlans(deck, ask, heardOn(deck)).then(
    (res) => {
      const now = usePicks.getState().plans[deck];
      if (planAsked[deck]?.mark !== mark || now?.track !== track) return;
      const merge = now.soft === soft;
      const by = merge ? { ...now.by } : {};
      ask.forEach((p, i) => (by[p] = res[i] ?? null));
      const got = nextStart(ask.map((p) => by[p]), at);
      const next = merge && now.next != null && (got == null || now.next < got) ? now.next : got;
      putPlans(deck, { track, soft, by, next });
    },
    () => undefined,
  );
}

/** Once a second: plans whose track left drop; plans a view shows whose
 * ground moved (tempo, key, bars, settings, an edit, the playhead reaching
 * a start) are asked again. Others wait as they are. */
function recheckPlans(lead: number | null) {
  const st = useStore.getState();
  for (const [k, set] of Object.entries(usePicks.getState().plans)) {
    const d = Number(k);
    if (set.track !== st.decks[d]?.meta?.path) {
      putPlans(d, null);
      delete planAsked[d];
      continue;
    }
    if ((d !== lead && !planViews.has(d)) || planTimers[d]) continue;
    // Only once the answers in hand are the latest: one pass, one ask.
    if (set.next != null && posOf(d) + LATE_SECS >= set.next && planAsked[d]?.mark === `${set.track}\n${set.soft}`) planPass[d] = (planPass[d] ?? 0) + 1;
    if (planAsked[d]?.mark !== `${set.track}\n${planSoft(d)}`) askPlans(d, Object.keys(set.by));
  }
}

/** The plans from a deck's track as it is now, by path. */
export function usePlans(deck: number | null): Record<string, MixAdvice | null> | null {
  const set = usePicks((s) => (deck != null ? s.plans[deck] : undefined));
  const path = useStore((s) => (deck != null ? (s.decks[deck]?.meta?.path ?? null) : null));
  return set && set.track === path ? set.by : null;
}

/** "8 тактов", "12 с" or "без наложения". */
export function mixLength(a: MixAdvice): string {
  if (a.bars != null) return barsLabel(a.bars * 4);
  return a.mode === "cut" || a.len < 0.5 ? "без наложения" : `${Math.round(a.len)} с`;
}

/** A plan said in full: «Из A начать на 3:44 — начало аутро. B — с 0:32:
 * дроп B совпадёт с концом перехода. 8 тактов. Темп B −1.6 % …». */
export function planText(a: MixAdvice, deck: number, keyLockOn: boolean): string {
  const out = [`Из ${DECK_NAMES[deck] ?? ""} начать на ${formatTime(a.outAt)} — ${whyText(a.whyOut)}.`];
  if (a.inAt != null) out.push(`B — с ${formatTime(a.inAt)}${a.whyIn ? `: ${whyText(a.whyIn, "in")}` : ""}.`);
  const len = mixLength(a);
  out.push(`${len[0].toUpperCase()}${len.slice(1)}.`);
  const adv = adviceLine(a, keyLockOn);
  if (adv) out.push(adv);
  return out.join(" ");
}

// ----------------------------------------------------------------- loop --

let lastLoaded: number | null = null;
/** The lead's track and since when (online picks wait a moment). */
let leadSince = { path: "", at: 0 };
let localAsked = { sig: "", at: 0 };
let localSeq = 0;
let libraryAt = 0;
let libraryRef: unknown = null;

function tick() {
  const st = useStore.getState();
  const snap = st.status;
  const shown = shownDecks(st.fourDecks);
  const decks = st.decks.map((d, i) => ({
    loaded: !!snap?.decks[i]?.loaded || !!d.meta,
    playing: !!snap?.decks[i]?.playing,
    outGain: snap?.decks[i]?.outGain ?? 0,
  }));
  const lead = leadDeck(decks, shown, lastLoaded);
  const path = lead != null ? (st.decks[lead]?.meta?.path ?? null) : null;
  const now = Date.now();
  if (path !== leadSince.path) leadSince = { path: path ?? "", at: now };
  const p = usePicks.getState();
  if (p.lead !== lead || p.leadPath !== path) {
    usePicks.setState({ lead, leadPath: path, ...(p.leadPath !== path ? { local: [], localCount: 0 } : {}) });
  }
  recheckPlans(lead);

  // Online: the lead once it has played a moment, and what views want.
  if (lead != null && decks[lead].playing && now - leadSince.at >= 1500) ask(lead);
  for (const d of wanted) ask(d);

  // The library's picks for the lead: when its track, how it is heard or
  // the links change (a moment later), and now and then when the library does.
  if (lead == null || !path) return;
  const h = heardOn(lead);
  const exclude = st.decks.map((d) => d.meta?.path).filter((x): x is string => !!x);
  const mood = (localStorage.getItem(MOOD_KEY) as Mood) || "keep";
  if (st.library !== libraryRef && now - libraryAt >= 5000) {
    libraryRef = st.library;
    libraryAt = now;
  }
  const sig = `${path}|${h.bpm}|${h.camelot}|${mood}|${exclude.join("\n")}|${libraryAt}|${useTrackLinks.getState().epoch}`;
  if (sig === localAsked.sig || now - leadSince.at < 1500) return;
  localAsked = { sig, at: now };
  const my = ++localSeq;
  api.suggestTracks({ path, bpm: h.bpm, camelot: h.camelot }, exclude, mood).then(
    (r) => {
      if (my !== localSeq || usePicks.getState().leadPath !== path) return;
      const local = r.picks.slice(0, 5);
      usePicks.setState({ local, localCount: r.picks.length });
      // Their timing, for "Дальше".
      askPlans(lead, local.filter((x) => x.track.analyzed).map((x) => x.track.path));
    },
    () => undefined,
  );
}

/** Start working things out; once, when the window starts. */
export function startPicks(): () => void {
  let prevPaths = useStore.getState().decks.map((d) => d.meta?.path ?? null);
  const offStore = useStore.subscribe((s, was) => {
    if (was.editing && !s.editing) planEpoch++;
    const paths = s.decks.map((d) => d.meta?.path ?? null);
    paths.forEach((p, i) => {
      if (p && p !== prevPaths[i]) lastLoaded = i;
    });
    prevPaths = paths;
  });
  const timer = window.setInterval(tick, 1000);
  const offLinks = watchTrackLinks();
  const off = listen<{ key: string; done: number; total: number }>("online-progress", (e) => {
    const { key, done, total } = e.payload;
    const online = usePicks.getState().online;
    for (const [d, o] of Object.entries(online)) {
      if (o.loading && o.key === key) putOnline(Number(d), { ...o, progress: { done, total } });
    }
  });
  return () => {
    offStore();
    window.clearInterval(timer);
    offLinks();
    off.then((f) => f());
  };
}
