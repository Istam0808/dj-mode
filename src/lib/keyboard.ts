// Keyboard: physical key codes (so any layout works, Russian included),
// each with a script that the backend runs. The keys are edited in the
// keyboard window; see src-tauri/src/control for the scripts.
import { api } from "./api";
import { useStore } from "./store";

const KEY_NAMES: Record<string, string> = {
  ArrowUp: "↑",
  ArrowDown: "↓",
  ArrowLeft: "←",
  ArrowRight: "→",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  Comma: ",",
  Period: ".",
  Slash: "/",
  Minus: "-",
  Equal: "=",
  Backquote: "`",
  IntlBackslash: "§",
  PageUp: "PgUp",
  PageDown: "PgDn",
  Space: "Пробел",
  Enter: "Enter",
  Backspace: "⌫",
  Delete: "Del",
};

export function keyName(code: string) {
  return KEY_NAMES[code] ?? code.replace(/^Key|^Digit/, "").replace(/^Numpad/, "Num ");
}

export function describeKey(k: { code: string; shift: boolean }) {
  return (k.shift ? "Shift + " : "") + keyName(k.code);
}

/** Keys that are not bound on their own. */
const MODIFIERS = new Set(["ShiftLeft", "ShiftRight", "ControlLeft", "ControlRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight", "CapsLock", "Tab", "Fn"]);

/** Keys that repeat while held (the rest act once per press). */
const REPEATS = /^(Arrow|Page|Bracket)/;

type Learner = (key: { code: string; shift: boolean } | null) => void;
let learner: Learner | null = null;

/** Key Learn: the next key goes to `cb` (null on Escape) instead of doing
 *  what it does. Returns a function that stops listening. */
export function learnKey(cb: Learner) {
  learner = cb;
  return () => {
    if (learner === cb) learner = null;
  };
}

/** Install global handlers. Returns a cleanup function. */
export function installKeyboard() {
  const held = new Set<string>();

  // Key Learn goes first, before any other handler sees the key.
  const learn = (e: KeyboardEvent) => {
    if (!learner || MODIFIERS.has(e.code)) return;
    e.preventDefault();
    e.stopPropagation();
    const cb = learner;
    learner = null;
    cb(e.code === "Escape" ? null : { code: e.code, shift: e.shiftKey });
  };

  const down = (e: KeyboardEvent) => {
    const t = e.target as HTMLElement | null;
    if (t && (t.tagName === "INPUT" || t.tagName === "SELECT" || t.tagName === "TEXTAREA")) return;
    if ((e.metaKey || e.ctrlKey) && e.code === "KeyF") {
      e.preventDefault();
      window.dispatchEvent(new Event("dj-focus-search"));
      return;
    }
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.code === "Escape") {
      useStore.setState({ settingsOpen: false, helpOpen: false, midiOpen: false });
      return;
    }
    const k = useStore.getState().keys.find((x) => x.code === e.code && x.shift === e.shiftKey);
    if (!k) return;
    e.preventDefault();
    if (e.repeat && !REPEATS.test(e.code)) return;
    held.add(e.code);
    api.controlKey(e.code, e.shiftKey, true).catch(console.warn);
  };

  const up = (e: KeyboardEvent) => {
    if (held.delete(e.code)) api.controlKey(e.code, e.shiftKey, false).catch(console.warn);
  };

  // Releasing keys when the window loses focus avoids stuck bends/cues.
  const blur = () => {
    if (!held.size) return;
    held.clear();
    api.controlKeysUp().catch(console.warn);
  };

  window.addEventListener("keydown", learn, true);
  window.addEventListener("keydown", down);
  window.addEventListener("keyup", up);
  window.addEventListener("blur", blur);
  return () => {
    window.removeEventListener("keydown", learn, true);
    window.removeEventListener("keydown", down);
    window.removeEventListener("keyup", up);
    window.removeEventListener("blur", blur);
  };
}
