// The look on the page: which theme's variables are in force, and sending a
// changed look to the backend. The page's first colours are set before any
// of this runs, by index.html from the same `window.__DJ_LOOK__`.
import { api } from "./api";
import { cleanLook, readHex, rowHeight, TOKENS, type BaseTheme, type LookSettings } from "./look";
import { readPalette } from "./palette";
import { useStore } from "./store";

/** Put a look on the page: the base theme, a user theme's own colours over
 * it, the library's font. The layout is React's (`data-layout` in App). */
export function applyLook(look: LookSettings) {
  const root = document.documentElement;
  root.dataset.theme = look.base;
  for (const t of TOKENS) {
    const v = look.vars[t];
    if (v) root.style.setProperty(`--${t}`, v);
    else root.style.removeProperty(`--${t}`);
  }
  root.style.setProperty("--lib-font", `${look.libraryFont}px`);
  root.style.setProperty("--lib-row", `${rowHeight(look.libraryFont)}px`);
  readPalette();
}

/** The main window's look, before its first render. index.html has set all
 * that the settings file names, colours of a theme or not: only what
 * `applyLook` knows stays. */
export function bootLook() {
  document.documentElement.removeAttribute("style");
  applyLook(useStore.getState().look);
}

/** The look as it is saved, once the backend answers. `__DJ_LOOK__` is from
 * the start of the app, so after a reload of the page it may be an old one. */
export function takeSavedLook(saved: LookSettings) {
  const look = cleanLook(saved);
  useStore.setState({ look });
  applyLook(look);
}

let timer = 0;

/** Change the look: at once here, a moment later in the settings file. */
export function saveLook(patch: Partial<LookSettings>) {
  const look = { ...useStore.getState().look, ...patch };
  useStore.setState({ look });
  applyLook(look);
  window.clearTimeout(timer);
  timer = window.setTimeout(() => {
    api.lookSet(useStore.getState().look).catch((e) => useStore.getState().notify(String(e)));
  }, 300);
}

const known = new Map<BaseTheme, Record<string, string>>();

/** All tokens of a built-in theme, read from the style sheet through an
 * element that wears it. */
export function tokensOf(base: BaseTheme): Record<string, string> {
  const had = known.get(base);
  if (had) return had;
  const probe = document.createElement("div");
  probe.dataset.theme = base;
  probe.hidden = true;
  document.body.append(probe);
  const css = getComputedStyle(probe);
  const out: Record<string, string> = {};
  for (const t of TOKENS) out[t] = readHex(css.getPropertyValue(`--${t}`)) ?? "#808080";
  probe.remove();
  known.set(base, out);
  return out;
}
