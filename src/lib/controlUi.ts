// What keys, pads and controllers ask the window to do (see
// src-tauri/src/control): browse, load, play the pads of the deck's page,
// turn an effect's knob.
import { listen } from "@tauri-apps/api/event";
import { loadToFreeDeck, visibleTracks } from "../components/Browser";
import { api } from "./api";
import { fxDef } from "./fx";
import { layoutFrom } from "./look";
import { PAD_PAGES, padDown, padUp } from "./pads";
import { samplerPadDown, samplerPadUp } from "./sampler";
import { showScratchView } from "./scratchStore";
import { lowerPlaying, useStore, type PadPage } from "./store";
import type { ControlUi } from "./types";
import { startVideoOut, stopVideoOut } from "../video/avout";

/** Move the browser selection by `d` rows. */
export function moveSelection(d: number) {
  const s = useStore.getState();
  if (!visibleTracks.length) return;
  const i = visibleTracks.findIndex((t) => t.path === s.selected);
  const next = Math.max(0, Math.min(visibleTracks.length - 1, i < 0 ? 0 : i + d));
  useStore.setState({ selected: visibleTracks[next].path, selection: [visibleTracks[next].path] });
}

/** Pads held from a key or a controller, with the page they went down on. */
const heldPads = new Map<string, PadPage>();

/** The page after (or before) the deck's, or the one named. */
export function pageFrom(current: PadPage, name: string): PadPage | null {
  const ids = PAD_PAGES.map((p) => p.id);
  const i = ids.indexOf(current);
  if (name === "next") return ids[(i + 1) % ids.length];
  if (name === "prev") return ids[(i - 1 + ids.length) % ids.length];
  return ids.includes(name as PadPage) ? (name as PadPage) : null;
}

/** The deck's first effect with this knob: set it (0…1) or turn it. */
function fxParam(deck: number, index: number, value: number | null, by: number | null) {
  const st = useStore.getState();
  const fx = st.deckUi[deck].fx;
  const slot = fx.findIndex((f) => f.kind && fxDef(f.kind)?.params[index]);
  if (slot < 0) return;
  const p = fxDef(fx[slot].kind)!.params[index]!;
  const cur = fx[slot].params[index];
  let next: number;
  if (p.steps) {
    const n = p.steps.length;
    let i = Math.max(0, p.steps.findIndex((s) => Math.abs(s - cur) < 1e-6));
    if (value != null) i = Math.round(value * (n - 1));
    else if (by) i = Math.max(0, Math.min(n - 1, i + Math.sign(by)));
    next = p.steps[i];
  } else {
    next = value != null ? value : Math.max(0, Math.min(1, cur + (by ?? 0) / 128));
  }
  if (next === cur) return;
  st.setDeckUi(deck, {
    fx: fx.map((f, i) => (i === slot ? { ...f, params: f.params.map((v, j) => (j === index ? next : v)) as [number, number] } : f)),
  });
  api.deck(deck, { type: "setFxParam", value: { slot, index, value: next } });
}

export function handleControlUi(u: ControlUi) {
  const s = useStore.getState();
  switch (u.kind) {
    case "pad": {
      const id = `${u.deck}:${u.index}`;
      if (u.down) {
        const page = s.deckUi[u.deck].padPage;
        heldPads.set(id, page);
        padDown(u.deck, page, u.index, u.shift);
      } else {
        const page = heldPads.get(id);
        heldPads.delete(id);
        if (page) padUp(u.deck, page, u.index);
      }
      return;
    }
    case "padPage": {
      const page = pageFrom(s.deckUi[u.deck].padPage, u.page);
      if (page) s.setDeckUi(u.deck, { padPage: page });
      return;
    }
    case "sampler":
      if (u.down) samplerPadDown(u.index, false, u.deck);
      else samplerPadUp(u.index);
      return;
    case "browse":
      return moveSelection(u.by);
    case "sandbox":
      return u.on ? s.sandboxStart() : s.sandboxEnd();
    case "broadcast":
      return (u.on ? api.broadcastStart() : api.broadcastStop()).catch((e) => s.notify(String(e)));
    case "videoRecord":
      return u.on ? startVideoOut("file") : stopVideoOut("file");
    case "layout": {
      const next = layoutFrom(s.look.layout, u.name, s.fourDecks && lowerPlaying().length > 0);
      if (next) s.setLayout(next);
      return;
    }
    case "scratchView":
      return showScratchView(u.on);
    case "load":
      if (s.selected) s.loadTrack(u.deck, s.selected);
      return;
    case "loadFree":
      if (s.selected) loadToFreeDeck(s.selected);
      return;
    case "loadPath":
      return s.loadTrack(u.deck, u.path);
    case "fxParam":
      return fxParam(u.deck, u.index, u.value, u.by);
  }
}

/** Listen for the backend's requests. Resolves to the unlisten function. */
export function installControlUi() {
  return listen<ControlUi>("control-ui", (e) => handleControlUi(e.payload));
}
