import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { COLOR_FX, colorFxDef } from "../lib/fx";
import { DECK_COLORS, DECK_NAMES, live, useStore } from "../lib/store";
import type { CrossfaderCurve } from "../lib/types";
import { Fader } from "./Fader";
import { FxRack, MASTER_COLOR } from "./FxRack";
import { Knob } from "./Knob";
import { VuMeter } from "./VuMeter";

/** Picks what the deck's filter knob does. */
function ColorFxPick({ deck }: { deck: number }) {
  const current = useStore((s) => s.channels[deck].colorFx);
  const setChannel = useStore((s) => s.setChannel);
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const close = (e: PointerEvent) => {
      if (!box.current?.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [open]);
  return (
    <div className="color-fx" ref={box}>
      <button className="color-fx-name" onClick={() => setOpen(!open)} title="Что делает ручка фильтра (Color FX)" aria-haspopup="menu" aria-expanded={open}>
        <span>COLOR</span>
        {colorFxDef(current).label} ▾
      </button>
      {open && (
        <div className={`color-menu color-menu-${deck === 0 ? "left" : "right"}`} role="menu">
          {COLOR_FX.map((c) => (
            <button
              key={c.id}
              role="menuitemradio"
              aria-checked={c.id === current}
              className={c.id === current ? "on" : ""}
              title={c.help}
              onClick={() => {
                setOpen(false);
                setChannel(deck, { colorFx: c.id });
              }}
            >
              {c.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** The master effects, over the top of the mixer while open. */
function MasterFxPanel() {
  const open = useStore((s) => s.masterFxOpen);
  useEffect(() => {
    if (!open) return;
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") useStore.setState({ masterFxOpen: false });
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [open]);
  if (!open) return null;
  return (
    <div className="master-fx-panel" style={{ "--deck": MASTER_COLOR } as React.CSSProperties}>
      <header>
        <span>MASTER FX</span>
        <small>на весь микс, в такт играющей деке</small>
        <button className="icon-btn" onClick={() => useStore.setState({ masterFxOpen: false })} title="Свернуть (Esc). Включённые эффекты продолжат работать">
          ×
        </button>
      </header>
      <FxRack target="master" />
    </div>
  );
}

function Channel({ deck }: { deck: number }) {
  const ch = useStore((s) => s.channels[deck]);
  const setChannel = useStore((s) => s.setChannel);
  const pfl = useStore((s) => s.status?.decks[deck]?.pfl ?? false);
  const color = DECK_COLORS[deck];
  const eq = (band: number, label: string) => (
    <Knob
      label={label}
      value={ch.eq[band]}
      min={-1}
      max={1}
      defaultValue={0}
      bipolar
      color={ch.eq[band] <= -0.99 ? "#ff4d5e" : color}
      onChange={(v) => {
        const next = [...ch.eq] as [number, number, number];
        next[band] = v;
        setChannel(deck, { eq: next });
      }}
      title={`${label}: влево до упора — полностью убрать полосу`}
    />
  );
  return (
    <div className={`channel channel-${deck === 0 ? "left" : "right"}`} style={{ "--deck": color } as React.CSSProperties}>
      <div className="channel-name">{DECK_NAMES[deck]}</div>
      <div className="channel-knobs">
        <Knob
          label="GAIN"
          value={ch.gainDb}
          min={-12}
          max={12}
          defaultValue={0}
          bipolar
          color={color}
          onChange={(v) => setChannel(deck, { gainDb: v })}
          title={`Gain ${ch.gainDb.toFixed(1)} dB`}
        />
        {eq(2, "HIGH")}
        {eq(1, "MID")}
        {eq(0, "LOW")}
        <Knob
          label={colorFxDef(ch.colorFx).label}
          value={ch.filter}
          min={-1}
          max={1}
          defaultValue={0}
          bipolar
          color="#b06bff"
          onChange={(v) => setChannel(deck, { filter: Math.abs(v) < 0.02 ? 0 : v })}
          title={`${colorFxDef(ch.colorFx).help}. В центре — выключено, двойной клик — в центр`}
        />
        <ColorFxPick deck={deck} />
      </div>
      <button
        className={`pfl ${pfl ? "on" : ""}`}
        onClick={() => api.deck(deck, { type: "setPfl", value: !pfl })}
        title="Прослушка в наушниках"
      >
        🎧 CUE
      </button>
      <div className="channel-fader">
        <VuMeter read={() => live.status?.decks[deck]?.peak ?? null} stereo />
        <Fader
          className="volume-fader"
          value={ch.volume}
          defaultValue={1}
          onChange={(v) => setChannel(deck, { volume: v })}
          color={color}
          title="Громкость канала"
        />
      </div>
    </div>
  );
}

const CURVES: { id: CrossfaderCurve; label: string; title: string }[] = [
  { id: "smooth", label: "◠", title: "Плавная (постоянная мощность)" },
  { id: "full", label: "▭", title: "Обе деки на полную в центре" },
  { id: "cut", label: "⊓", title: "Резкая — для скретча" },
];

export function Mixer() {
  const crossfader = useStore((s) => s.crossfader);
  const curve = useStore((s) => s.curve);
  const master = useStore((s) => s.masterVolume);
  const phonesVol = useStore((s) => s.phonesVolume);
  const phonesMix = useStore((s) => s.phonesMix);
  const limiting = useStore((s) => (s.status?.limiterGain ?? 1) < 0.97);
  const fxOpen = useStore((s) => s.masterFxOpen);
  const fxOn = useStore((s) => s.status?.masterFxOn?.some(Boolean) ?? false);
  const st = useStore.getState();
  return (
    <section className="mixer">
      <MasterFxPanel />
      <div className="mixer-top">
        <Channel deck={0} />
        <div className="master">
          <div className="channel-name">MASTER</div>
          <VuMeter className="master-vu" read={() => live.status?.masterPeak ?? null} stereo />
          <div className={`limiter ${limiting ? "on" : ""}`} title="Лимитер мастера: горит, когда сигнал сжимается">
            LIMIT
          </div>
          <Knob label="MASTER" value={master} min={0} max={1.2} defaultValue={0.8} color="#3ee08f" onChange={st.setMasterVolume} />
          <Knob
            label="PHONES"
            value={phonesVol}
            min={0}
            max={1.2}
            defaultValue={0.8}
            color="#e8edf5"
            onChange={(v) => st.setPhones(v, phonesMix)}
            title="Громкость наушников"
          />
          <Knob
            label="CUE MIX"
            value={phonesMix}
            min={0}
            max={1}
            defaultValue={0}
            color="#e8edf5"
            onChange={(v) => st.setPhones(phonesVol, v)}
            title="Наушники: влево — только CUE, вправо — только мастер"
          />
          <button
            className={`master-fx-btn ${fxOn ? "on" : ""} ${fxOpen ? "open" : ""}`}
            onClick={() => useStore.setState({ masterFxOpen: !fxOpen })}
            title={`Мастер-эффекты${fxOn ? " (сейчас включены)" : ""}: ${fxOpen ? "свернуть" : "показать"}`}
            aria-expanded={fxOpen}
          >
            FX
          </button>
        </div>
        <Channel deck={1} />
      </div>
      <div className="crossfader-row">
        <span className="xf-label" style={{ color: DECK_COLORS[0] }}>
          A
        </span>
        <Fader
          orientation="horizontal"
          className="crossfader"
          value={crossfader}
          min={-1}
          max={1}
          defaultValue={0}
          centerMark
          onChange={st.setCrossfader}
          title="Кроссфейдер (двойной клик — в центр)"
        />
        <span className="xf-label" style={{ color: DECK_COLORS[1] }}>
          B
        </span>
        <div className="curves">
          {CURVES.map((c) => (
            <button key={c.id} className={`tiny ${curve === c.id ? "on" : ""}`} title={c.title} onClick={() => st.setCurve(c.id)}>
              {c.label}
            </button>
          ))}
        </div>
      </div>
    </section>
  );
}
