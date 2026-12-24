import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { COLOR_FX, colorFxDef, MIX_FX } from "../lib/fx";
import { useEscape } from "../lib/hooks";
import { inUse, RESONANCE, shows } from "../lib/look";
import { showScratchView, useScratch } from "../lib/scratchStore";
import { DECK_COLORS, DECK_NAMES, externalPairs, live, shownDecks, useStore } from "../lib/store";
import type { CrossfaderCurve, XfAssign } from "../lib/types";
import { Fader } from "./Fader";
import { FxRack, MASTER_COLOR } from "./FxRack";
import { Knob } from "./Knob";
import { ScratchView } from "./ScratchView";
import { VuMeter } from "./VuMeter";

/** Picks what the deck's filter knob does. */
function ColorFxPick({ deck }: { deck: number }) {
  const current = useStore((s) => s.channels[deck].colorFx);
  const resonance = useStore((s) => s.channels[deck].resonance);
  const shown = useStore((s) => shows(s.look.layout, "colorFx", inUse.colorFx(s.channels[deck])));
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
  // Not while the menu is open: the resonance on its way through the usual
  // value would take the slider out of the hand.
  if (!shown && !open) return null;
  return (
    <div className="color-fx" ref={box}>
      <button className="color-fx-name" onClick={() => setOpen(!open)} title="Что делает ручка фильтра (Color FX)" aria-haspopup="menu" aria-expanded={open}>
        <span>COLOR</span>
        {colorFxDef(current).label} ▾
      </button>
      {open && (
        <div className={`color-menu color-menu-${deck % 2 === 0 ? "left" : "right"}`} role="menu">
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
          <label className="color-res" title="Резонанс фильтра: пик на частоте среза (двойной клик — как было)">
            <span>РЕЗОНАНС</span>
            <input
              type="range"
              min={0}
              max={1}
              step={0.01}
              value={resonance}
              onChange={(e) => setChannel(deck, { resonance: Number(e.target.value) })}
              onDoubleClick={() => setChannel(deck, { resonance: RESONANCE })}
            />
          </label>
        </div>
      )}
    </div>
  );
}

/** Picks the effect the crossfader brings in on the deck it leaves. */
function MixFxPick() {
  const current = useStore((s) => s.mixFx);
  const setMixFx = useStore((s) => s.setMixFx);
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
  const def = MIX_FX.find((m) => m.id === current);
  return (
    <div className="mix-fx" ref={box}>
      <button
        className={`mix-fx-name ${def ? "on" : ""}`}
        onClick={() => setOpen(!open)}
        title={def ? `Mix FX: ${def.help}` : "Mix FX: эффект на деку, которую уводит кроссфейдер"}
        aria-haspopup="menu"
        aria-expanded={open}
      >
        <span>MIX</span>
        {def?.label ?? "OFF"} ▾
      </button>
      {open && (
        <div className="color-menu mix-menu" role="menu">
          {MIX_FX.map((m) => (
            <button
              key={m.id}
              role="menuitemradio"
              aria-checked={m.id === current}
              className={m.id === current ? "on" : ""}
              title={m.help}
              onClick={() => {
                setOpen(false);
                setMixFx(m.id);
              }}
            >
              {m.label}
            </button>
          ))}
          <button
            role="menuitemradio"
            aria-checked={current === null}
            className={`mix-off ${current === null ? "on" : ""}`}
            onClick={() => {
              setOpen(false);
              setMixFx(null);
            }}
          >
            OFF
          </button>
        </div>
      )}
    </div>
  );
}

/** The master effects, over the top of the mixer while open. */
function MasterFxPanel() {
  const open = useStore((s) => s.masterFxOpen);
  const box = useRef<HTMLDivElement>(null);
  useEscape(open, box, () => useStore.setState({ masterFxOpen: false }));
  if (!open) return null;
  return (
    <div className="master-fx-panel" ref={box} style={{ "--deck": MASTER_COLOR } as React.CSSProperties}>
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

/** The decks on one side of the crossfader. */
function XfLabel({ side, four }: { side: "left" | "right"; four: boolean }) {
  const channels = useStore((s) => s.channels);
  const decks = shownDecks(four).filter((d) => channels[d].xf === side);
  return (
    <span className="xf-label">
      {decks.length === 0 && "—"}
      {decks.map((d) => (
        <span key={d} style={{ color: DECK_COLORS[d] }}>
          {DECK_NAMES[d]}
        </span>
      ))}
    </span>
  );
}

const XF_SIDES: { id: XfAssign; label: string; title: string }[] = [
  { id: "left", label: "◀", title: "левая сторона кроссфейдера" },
  { id: "thru", label: "—", title: "мимо кроссфейдера: слышно всегда" },
  { id: "right", label: "▶", title: "правая сторона кроссфейдера" },
];

/** Which side of the crossfader the channel is on. */
function XfPick({ deck }: { deck: number }) {
  const xf = useStore((s) => s.channels[deck].xf);
  const setChannel = useStore((s) => s.setChannel);
  return (
    <div className="xf-pick" role="group" title="Сторона кроссфейдера">
      {XF_SIDES.map((x) => (
        <button key={x.id} className={xf === x.id ? "on" : ""} onClick={() => setChannel(deck, { xf: x.id })} title={`Дека ${DECK_NAMES[deck]}: ${x.title}`} aria-pressed={xf === x.id}>
          {x.label}
        </button>
      ))}
    </div>
  );
}

function Channel({ deck, four }: { deck: number; four: boolean }) {
  const ch = useStore((s) => s.channels[deck]);
  const setChannel = useStore((s) => s.setChannel);
  const pfl = useStore((s) => s.status?.decks[deck]?.pfl ?? false);
  const color = DECK_COLORS[deck];
  const knob = four ? 30 : undefined;
  const eq = (band: number, label: string) => (
    <Knob
      label={label}
      value={ch.eq[band]}
      min={-1}
      max={1}
      defaultValue={0}
      bipolar
      size={knob}
      color={ch.eq[band] <= -0.99 ? "var(--red)" : color}
      onChange={(v) => {
        const next = [...ch.eq] as [number, number, number];
        next[band] = v;
        setChannel(deck, { eq: next });
      }}
      title={`${label}: влево до упора — полностью убрать полосу`}
    />
  );
  return (
    <div className={`channel channel-${deck % 2 === 0 ? "left" : "right"}`} style={{ "--deck": color } as React.CSSProperties}>
      <div className="channel-name">{DECK_NAMES[deck]}</div>
      {(four || ch.xf !== (deck % 2 === 0 ? "left" : "right")) && <XfPick deck={deck} />}
      <div className="channel-knobs">
        <Knob
          label="GAIN"
          value={ch.gainDb}
          min={-12}
          max={12}
          defaultValue={0}
          bipolar
          size={knob}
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
          size={knob}
          color="var(--violet)"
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
  const external = useStore((s) => s.externalMixer);
  const four = useStore((s) => s.fourDecks);
  const layout = useStore((s) => s.look.layout);
  const pickMaster = useStore((s) => shows(s.look.layout, "masterFx", inUse.masterFx(s.status, s.masterFxOpen)));
  const mixFx = useStore((s) => s.mixFx);
  const scratchOpen = useScratch((s) => s.open);
  const pickScratch = useStore((s) => shows(s.look.layout, "scratch", inUse.scratch(s.status, scratchOpen)));
  const st = useStore.getState();
  // Four decks: C A · master · B D, the outer channels for the lower decks.
  return (
    <section className={`mixer ${external ? "external" : ""} ${four ? "four" : ""}`}>
      <MasterFxPanel />
      <ScratchView />
      <div className="mixer-top">
        {four && <Channel deck={2} four />}
        <Channel deck={0} four={four} />
        <div className="master">
          <div className="channel-name">MASTER</div>
          <VuMeter className="master-vu" read={() => live.status?.masterPeak ?? null} stereo />
          <div className={`limiter ${limiting ? "on" : ""}`} title="Лимитер мастера: горит, когда сигнал сжимается">
            LIMIT
          </div>
          <Knob label="MASTER" value={master} min={0} max={1.2} defaultValue={0.8} color="var(--green)" onChange={st.setMasterVolume} />
          <Knob
            label="PHONES"
            value={phonesVol}
            min={0}
            max={1.2}
            defaultValue={0.8}
            onChange={(v) => st.setPhones(v, phonesMix)}
            title="Громкость наушников"
          />
          <Knob
            label="CUE MIX"
            value={phonesMix}
            min={0}
            max={1}
            defaultValue={0}
            onChange={(v) => st.setPhones(phonesVol, v)}
            title="Наушники: влево — только CUE, вправо — только мастер"
          />
          {pickMaster && (
            <button
              className={`master-fx-btn ${fxOn ? "on" : ""} ${fxOpen ? "open" : ""}`}
              onClick={() => useStore.setState({ masterFxOpen: !fxOpen })}
              title={`Мастер-эффекты${fxOn ? " (сейчас включены)" : ""}: ${fxOpen ? "свернуть" : "показать"}`}
              aria-expanded={fxOpen}
            >
              FX
            </button>
          )}
          {pickScratch && (
            <button className={`master-fx-btn scr-btn ${scratchOpen ? "open" : ""}`} onClick={() => showScratchView(null)} title="Волны двух дек у кроссфейдера" aria-expanded={scratchOpen}>
              СКРЕТЧ
            </button>
          )}
        </div>
        <Channel deck={1} four={four} />
        {four && <Channel deck={3} four />}
      </div>
      {external > 0 && (
        <div className="external-note" title="Настройки → Схема подключения. Фейдеры и кроссфейдер здесь влияют только на запись микса">
          Внешний микшер: {externalPairs(external, shownDecks(four))}
          {four && external < 8 && ` · ${external < 6 ? "C и D" : "D"} не звучат: у карты ${external} выходов`}
        </div>
      )}
      <div className="crossfader-row">
        <XfLabel side="left" four={four} />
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
        <XfLabel side="right" four={four} />
        {shows(layout, "mixFx", inUse.mixFx(mixFx)) && <MixFxPick />}
        {(() => {
          if (!shows(layout, "curve", inUse.curve(curve))) return null;
          // One button cycles the curves, to leave the crossfader its length.
          const i = Math.max(0, CURVES.findIndex((c) => c.id === curve));
          const next = CURVES[(i + 1) % CURVES.length];
          return (
            <button className="tiny curve-btn" title={`Кривая кроссфейдера: ${CURVES[i].title}. Клик — ${next.title.toLowerCase()}`} onClick={() => st.setCurve(next.id)}>
              {CURVES[i].label}
            </button>
          );
        })()}
      </div>
    </section>
  );
}
