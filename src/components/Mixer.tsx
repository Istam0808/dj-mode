import { api } from "../lib/api";
import { DECK_COLORS, DECK_NAMES, live, useStore } from "../lib/store";
import type { CrossfaderCurve } from "../lib/types";
import { Fader } from "./Fader";
import { Knob } from "./Knob";
import { VuMeter } from "./VuMeter";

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
          label="FILTER"
          value={ch.filter}
          min={-1}
          max={1}
          defaultValue={0}
          bipolar
          color="#b06bff"
          onChange={(v) => setChannel(deck, { filter: Math.abs(v) < 0.02 ? 0 : v })}
          title="Фильтр: влево — ФНЧ, вправо — ФВЧ"
        />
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
  const st = useStore.getState();
  return (
    <section className="mixer">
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
