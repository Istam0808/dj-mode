// Scratches in the window: the patterns and the banks as the backend has
// them, what is open, and what the pads of the two pages do. A store of its
// own: the big one knows nothing of it.
import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import { MAX_BANKS, padFor } from "./scratch";
import { live, useStore } from "./store";
import type { BankPad, ScratchBank, ScratchBanks, ScratchView } from "./types";

interface State {
  view: ScratchView | null;
  banks: ScratchBanks | null;
  /** The vertical waves over the mixer. */
  open: boolean;
  /** The pattern editor: the pattern (null: a new one), the pad it was opened
   * from, the deck to listen on. */
  edit: { id: string | null; pad: number | null; deck: number } | null;
  bankEdit: { bank: number; pad: number | null } | null;
}

export const useScratch = create<State>()(() => ({ view: null, banks: null, open: false, edit: null, bankEdit: null }));

const notify = (e: unknown) => useStore.getState().notify(String(e));

/** Follow the backend. Returns what stops it. */
export function startScratch(): () => void {
  let stopped = false;
  const off: (() => void)[] = [];
  const keep = (u: () => void) => (stopped ? u() : off.push(u));
  listen<ScratchView>("scratch-changed", (e) => useScratch.setState({ view: e.payload })).then(keep, console.error);
  listen<ScratchBanks>("scratch-banks-changed", (e) => takeBanks(e.payload)).then(keep, console.error);
  api.scratchGet().then((view) => useScratch.setState({ view }), console.warn);
  api.scratchBanksGet().then(takeBanks, console.warn);
  // Two panels in one place: the one opened last stays.
  off.push(useStore.subscribe((s, was) => s.masterFxOpen && !was.masterFxOpen && useScratch.setState({ open: false })));
  return () => {
    stopped = true;
    off.forEach((f) => f());
  };
}

/** Open (true), close (false) or the other one (null). */
export function showScratchView(on: boolean | null) {
  const open = on ?? !useScratch.getState().open;
  if (open) useStore.setState({ masterFxOpen: false });
  useScratch.setState({ open });
}

/** Change the pads, «ПОВЕРХ» or «Q». */
export function setScratch(change: Partial<Pick<ScratchView, "pads" | "over" | "quantize">>) {
  api.scratchSet(change).then((view) => useScratch.setState({ view }), notify);
}

// ------------------------------------------------------------- the pads --

export function scratchPadDown(deck: number, pad: number, shift: boolean) {
  (shift ? api.scratchStop(deck) : api.scratchPad(deck, pad, true)).catch(notify);
}

export function scratchPadUp(deck: number, pad: number) {
  // Whatever kept it from starting has been said.
  api.scratchPad(deck, pad, false).catch(console.warn);
}

/** The bank whose pads are out. */
export function activeBank(): { index: number; bank: ScratchBank } | null {
  const b = useScratch.getState().banks;
  return b?.banks[b.active] ? { index: b.active, bank: b.banks[b.active] } : null;
}

export function bankPadDown(deck: number, pad: number, shift: boolean) {
  if (shift) return void api.scratchBankBack(deck).catch(notify);
  const a = activeBank();
  if (!a) return;
  if (!a.bank.pads[pad]) return useScratch.setState({ bankEdit: { bank: a.index, pad } });
  api.scratchBankLoad(deck, pad).catch(notify);
}

// ------------------------------------------------------------ the banks --

/** Changes sent and not answered: until then the banks on screen are newer
 * than those that come in. */
let sent = 0;

function takeBanks(v: ScratchBanks) {
  const mine = useScratch.getState().banks;
  useScratch.setState({ banks: sent && mine ? { ...v, active: mine.active, banks: mine.banks } : v });
}

/** Show the changed banks at once and save them. */
export function saveBanks(active: number, banks: ScratchBank[]) {
  const now = useScratch.getState().banks;
  if (!now) return;
  if (banks.length > MAX_BANKS) return notify(`Больше ${MAX_BANKS} банков не сохранить`);
  useScratch.setState({ banks: { ...now, active, banks } });
  sent++;
  const done = (v: ScratchBanks) => {
    sent--;
    takeBanks(v);
  };
  api.scratchBanksSet({ active, banks }).then(done, (e) => {
    notify(e);
    // Not kept: back to what there is.
    api.scratchBanksGet().then(done, () => sent--);
  });
}

/** One pad changed; `null` empties it. */
export function saveBankPad(bank: number, pad: number, p: BankPad | null) {
  const now = useScratch.getState().banks;
  if (!now?.banks[bank]) return;
  saveBanks(
    now.active,
    now.banks.map((b, i) => (i === bank ? { ...b, pads: Array.from({ length: 8 }, (_, k) => (k === pad ? p : (b.pads[k] ?? null))) } : b)),
  );
}

/** A file on a pad: named after the library's track when it is one. */
export function assignBankPad(bank: number, pad: number, path: string) {
  const title = useStore.getState().library.tracks.find((t) => t.path === path)?.title;
  saveBankPad(bank, pad, padFor(path, title, useScratch.getState().banks?.banks[bank]?.pads[pad]));
}

/** The next bank, or the one before. */
export function turnBank(back: boolean) {
  const b = useScratch.getState().banks;
  if (b && b.banks.length > 1) saveBanks((b.active + (back ? -1 : 1) + b.banks.length) % b.banks.length, b.banks);
}

/** A track or file dropped at `el`: if that is a pad of the scratch bank, put it there. */
export function dropOnBankPad(el: Element | null | undefined, path: string): boolean {
  const pad = el?.closest("[data-bank-pad]")?.getAttribute("data-bank-pad");
  if (pad == null) return false;
  const a = activeBank();
  if (a) assignBankPad(a.index, Number(pad), path);
  return true;
}

/** Status of deck `deck`, as it is now. */
export const deckNow = (deck: number) => live.status?.decks[deck];
