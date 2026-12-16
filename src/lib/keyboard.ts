// Keyboard shortcuts. Uses physical key codes, so they work the same on
// any keyboard layout (Russian included).
import { api } from "./api";
import { ROLL_SIZES } from "./format";
import { live, useStore } from "./store";
import { loadToFreeDeck, visibleTracks } from "../components/Browser";

interface Binding {
  code: string;
  shift?: boolean;
  label: string;
  group: string;
  down(e: KeyboardEvent): void;
  up?(): void;
}

const deckKeys = [
  { play: "KeyF", cue: "KeyD", sync: "KeyS", loop: "KeyR", keyLock: "KeyE", slip: "KeyA", back: "KeyQ", fwd: "KeyW", slow: "KeyZ", fast: "KeyX", pads: ["Digit1", "Digit2", "Digit3", "Digit4"] },
  { play: "KeyJ", cue: "KeyK", sync: "KeyL", loop: "KeyU", keyLock: "KeyI", slip: "Semicolon", back: "KeyO", fwd: "KeyP", slow: "KeyN", fast: "KeyM", pads: ["Digit7", "Digit8", "Digit9", "Digit0"] },
];

const KEY_NAMES: Record<string, string> = {
  ArrowUp: "↑",
  ArrowDown: "↓",
  ArrowLeft: "←",
  ArrowRight: "→",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  PageUp: "PgUp",
  PageDown: "PgDn",
};

function keyName(code: string) {
  return KEY_NAMES[code] ?? code.replace(/^Key|^Digit/, "");
}

function bindings(): Binding[] {
  const st = () => useStore.getState();
  const list: Binding[] = [];
  deckKeys.forEach((k, deck) => {
    const g = `Дека ${deck === 0 ? "A" : "B"}`;
    list.push(
      { code: k.play, label: "Play / Pause", group: g, down: () => api.deck(deck, { type: "togglePlay" }) },
      {
        code: k.cue,
        label: "CUE (держать — прослушка)",
        group: g,
        down: () => api.deck(deck, { type: "cueDown" }),
        up: () => api.deck(deck, { type: "cueUp" }),
      },
      {
        code: k.sync,
        label: "SYNC вкл/выкл",
        group: g,
        down: () => api.deck(deck, { type: "setSync", value: !live.status?.decks[deck]?.sync }),
      },
      {
        code: k.loop,
        label: "Авто-луп вкл/выкл",
        group: g,
        down: () => api.deck(deck, { type: "autoLoop", value: st().deckUi[deck].loopBeats }),
      },
      {
        code: k.keyLock,
        label: "Key Lock вкл/выкл",
        group: g,
        down: () => api.deck(deck, { type: "setKeyLock", value: !live.status?.decks[deck]?.keyLock }),
      },
      {
        code: k.slip,
        label: "Slip вкл/выкл",
        group: g,
        down: () => api.deck(deck, { type: "setSlip", value: !live.status?.decks[deck]?.slip }),
      },
      { code: k.back, label: "Прыжок назад", group: g, down: () => api.deck(deck, { type: "beatJump", value: -st().deckUi[deck].jumpBeats }) },
      { code: k.fwd, label: "Прыжок вперёд", group: g, down: () => api.deck(deck, { type: "beatJump", value: st().deckUi[deck].jumpBeats }) },
      {
        code: k.slow,
        label: "Притормозить (держать)",
        group: g,
        down: () => api.deck(deck, { type: "setBend", value: -0.04 }),
        up: () => api.deck(deck, { type: "setBend", value: 0 }),
      },
      {
        code: k.fast,
        label: "Подогнать (держать)",
        group: g,
        down: () => api.deck(deck, { type: "setBend", value: 0.04 }),
        up: () => api.deck(deck, { type: "setBend", value: 0 }),
      },
    );
    // Pads follow the deck's pad page: hot cues or loop rolls.
    k.pads.forEach((code, i) => {
      let rolling = false;
      const press = (shift: boolean) => {
        rolling = st().deckUi[deck].padPage === "roll";
        if (rolling) api.deck(deck, { type: "loopRoll", value: ROLL_SIZES[i] * (shift ? 0.75 : 1) });
        else api.deck(deck, { type: shift ? "hotCueDelete" : "hotCue", value: i });
      };
      const release = () => {
        if (rolling) api.deck(deck, { type: "loopRollEnd" });
        else api.deck(deck, { type: "hotCueRelease", value: i });
        rolling = false;
      };
      list.push({ code, label: `Пэд ${i + 1}: хот-кью / луп-ролл`, group: g, down: () => press(false), up: release });
      list.push({ code, shift: true, label: `Пэд ${i + 1}: удалить хот-кью / ролл ¾`, group: g, down: () => press(true), up: release });
    });
  });

  const g = "Общие";
  const move = (d: number) => {
    const s = st();
    if (!visibleTracks.length) return;
    const i = visibleTracks.findIndex((t) => t.path === s.selected);
    const next = Math.max(0, Math.min(visibleTracks.length - 1, i < 0 ? 0 : i + d));
    useStore.setState({ selected: visibleTracks[next].path });
  };
  list.push(
    { code: "ArrowUp", label: "Браузер: вверх", group: g, down: () => move(-1) },
    { code: "ArrowDown", label: "Браузер: вниз", group: g, down: () => move(1) },
    { code: "PageUp", label: "Браузер: на страницу вверх", group: g, down: () => move(-10) },
    { code: "PageDown", label: "Браузер: на страницу вниз", group: g, down: () => move(10) },
    {
      code: "Enter",
      label: "Загрузить выбранный на свободную деку",
      group: g,
      down: () => st().selected && loadToFreeDeck(st().selected!),
    },
    { code: "ArrowLeft", shift: true, label: "Загрузить выбранный на деку A", group: g, down: () => st().selected && st().loadTrack(0, st().selected!) },
    { code: "ArrowRight", shift: true, label: "Загрузить выбранный на деку B", group: g, down: () => st().selected && st().loadTrack(1, st().selected!) },
    { code: "BracketLeft", label: "Кроссфейдер влево", group: g, down: () => st().setCrossfader(st().crossfader - 0.1) },
    { code: "BracketRight", label: "Кроссфейдер вправо", group: g, down: () => st().setCrossfader(st().crossfader + 0.1) },
    { code: "Backslash", label: "Кроссфейдер в центр", group: g, down: () => st().setCrossfader(0) },
  );
  return list;
}

export const BINDINGS = bindings();

export function describeKey(b: Binding) {
  return (b.shift ? "Shift + " : "") + keyName(b.code);
}

/** Install global handlers. Returns a cleanup function. */
export function installKeyboard() {
  const held = new Map<string, Binding>();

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
      useStore.setState({ settingsOpen: false, helpOpen: false });
      return;
    }
    if (e.repeat && !e.code.startsWith("Arrow") && !e.code.startsWith("Page") && !e.code.startsWith("Bracket")) {
      e.preventDefault();
      return;
    }
    const b = BINDINGS.find((x) => x.code === e.code && !!x.shift === e.shiftKey);
    if (!b) return;
    e.preventDefault();
    b.down(e);
    if (b.up) held.set(e.code, b);
  };

  const up = (e: KeyboardEvent) => {
    const b = held.get(e.code);
    if (b) {
      held.delete(e.code);
      b.up?.();
    }
  };

  // Releasing keys when the window loses focus avoids stuck bends/cues.
  const blur = () => {
    held.forEach((b) => b.up?.());
    held.clear();
  };

  window.addEventListener("keydown", down);
  window.addEventListener("keyup", up);
  window.addEventListener("blur", blur);
  return () => {
    window.removeEventListener("keydown", down);
    window.removeEventListener("keyup", up);
    window.removeEventListener("blur", blur);
  };
}
