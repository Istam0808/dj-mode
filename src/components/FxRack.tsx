// Three effect slots for a deck: pick an effect, switch it on, turn its two
// knobs.
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { FX, FX_SLOTS, fxDef, paramText, type FxKind, type FxParam, type FxSlotUi } from "../lib/fx";
import { DECK_COLORS, useStore } from "../lib/store";
import { Knob } from "./Knob";

export function FxRack({ deck }: { deck: number }) {
  return (
    <div className="fx-rack">
      {Array.from({ length: FX_SLOTS }, (_, slot) => (
        <FxSlot key={slot} deck={deck} slot={slot} />
      ))}
    </div>
  );
}

function FxSlot({ deck, slot }: { deck: number; slot: number }) {
  const s = useStore((st) => st.deckUi[deck].fx[slot]);
  const on = useStore((st) => st.status?.decks[deck]?.fxOn[slot] ?? false);
  const [menu, setMenu] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const def = fxDef(s.kind);

  // Close the menu on any click outside it.
  useEffect(() => {
    if (!menu) return;
    const close = (e: PointerEvent) => {
      if (!box.current?.contains(e.target as Node)) setMenu(false);
    };
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [menu]);

  /** Change a copy of the deck's FX setup and store it. */
  const update = (f: (fx: FxSlotUi[]) => void) => {
    const st = useStore.getState();
    const fx = st.deckUi[deck].fx.map((x) => ({ ...x, params: [...x.params] as [number, number] }));
    f(fx);
    st.setDeckUi(deck, { fx });
  };

  const choose = (kind: FxKind | null) => {
    setMenu(false);
    if (kind === s.kind) return;
    update((fx) => {
      // An effect sits in one slot at a time, as in the engine.
      fx.forEach((other, i) => {
        if (i !== slot && kind && other.kind === kind) fx[i] = { kind: null, params: [0, 0] };
      });
      fx[slot] = { kind, params: kind ? ([...fxDef(kind)!.defaults] as [number, number]) : [0, 0] };
    });
    api.deck(deck, { type: "setFx", value: { slot, kind } });
  };

  const setParam = (index: number, value: number) => {
    if (s.params[index] === value) return;
    update((fx) => {
      fx[slot].params[index] = value;
    });
    api.deck(deck, { type: "setFxParam", value: { slot, index, value } });
  };

  return (
    <div className={`fx-slot ${on ? "on" : ""}`} ref={box}>
      <div className="fx-buttons">
        <button className="fx-name" onClick={() => setMenu(!menu)} title={def ? def.help : "Выбрать эффект"} aria-haspopup="menu" aria-expanded={menu}>
          {def?.label ?? "—"} ▾
        </button>
        <button
          className={`fx-on ${on ? "on" : ""}`}
          disabled={!def}
          onClick={() => api.deck(deck, { type: "setFxOn", value: { slot, on: !on } })}
          title={def ? `${on ? "Выключить" : "Включить"} ${def.label}` : undefined}
        >
          FX {slot + 1}
        </button>
      </div>
      {def &&
        def.params.map((p, i) =>
          p ? (
            <ParamKnob
              key={`${def.id}-${i}`}
              param={p}
              value={s.params[i]}
              defaultValue={def.defaults[i]}
              color={DECK_COLORS[deck]}
              onChange={(v) => setParam(i, v)}
            />
          ) : null,
        )}
      {menu && (
        <div className="fx-menu" role="menu">
          {FX.map((f) => (
            <button key={f.id} role="menuitemradio" aria-checked={f.id === s.kind} className={f.id === s.kind ? "on" : ""} onClick={() => choose(f.id)} title={f.help}>
              {f.label}
            </button>
          ))}
          <button role="menuitemradio" aria-checked={s.kind === null} className={s.kind === null ? "on" : ""} onClick={() => choose(null)} title="Пустой слот">
            —
          </button>
        </div>
      )}
    </div>
  );
}

/** A knob for one param: stepped values snap to their steps. */
function ParamKnob({
  param,
  value,
  defaultValue,
  color,
  onChange,
}: {
  param: FxParam;
  value: number;
  defaultValue: number;
  color: string;
  onChange(v: number): void;
}) {
  const text = paramText(param, value);
  if (param.steps) {
    const steps = param.steps;
    const index = Math.max(0, steps.findIndex((s) => Math.abs(s - value) < 1e-6));
    return (
      <Knob
        value={index}
        min={0}
        max={steps.length - 1}
        defaultValue={Math.max(0, steps.indexOf(defaultValue))}
        onChange={(v) => onChange(steps[Math.round(v)])}
        label={text}
        color={color}
        size={28}
        title={`${param.label}: ${text} доли`}
      />
    );
  }
  return (
    <Knob
      value={value}
      min={0}
      max={1}
      defaultValue={defaultValue}
      onChange={onChange}
      label={text}
      color={color}
      size={28}
      title={`${param.label}: ${Math.round(value * 100)}%`}
    />
  );
}
