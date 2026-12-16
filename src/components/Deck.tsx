import { useRef } from "react";
import { useShallow } from "zustand/react/shallow";
import { api } from "../lib/api";
import {
  beatsLabel,
  formatBpm,
  formatPitch,
  formatShift,
  formatTime,
  keyMatchShift,
  keysCompatible,
  pitchSemitones,
  ROLL_SIZES,
  shiftedKey,
} from "../lib/format";
import { useAnimationFrame } from "../lib/hooks";
import { DECK_COLORS, DECK_NAMES, live, livePosition, useStore, type PadPage } from "../lib/store";
import { Fader } from "./Fader";
import { JogWheel } from "./JogWheel";
import { Overview } from "./Overview";
import { HOT_CUE_COLORS } from "./waveDraw";

const PITCH_RANGES = [0.08, 0.16, 0.5];
const KEY_LOCK_KEYS = ["E", "I"];
const SLIP_KEYS = ["A", ";"];

/** Tempo, key lock and key shift of a deck, for key display. */
function usePitch(deck: number) {
  return useStore(
    useShallow((s) => {
      const d = s.status?.decks[deck];
      return { tempo: d?.tempo ?? 0, keyLock: !!d?.keyLock, keyShift: d?.keyShift ?? 0 };
    }),
  );
}
const JUMP_SIZES = [1, 2, 4, 8, 16, 32];

/** Text updated every animation frame without re-rendering React. */
function LiveText({ get, className }: { get: (now: number) => string; className?: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  const last = useRef("");
  useAnimationFrame((now) => {
    const s = get(now);
    if (s !== last.current && ref.current) {
      ref.current.textContent = s;
      last.current = s;
    }
  });
  return <span ref={ref} className={className} />;
}

function DeckHeader({ deck }: { deck: number }) {
  const info = useStore((s) => s.decks[deck]);
  const other = useStore((s) => s.decks[1 - deck]);
  const pitch = usePitch(deck);
  const otherPitch = usePitch(1 - deck);
  const tempo = pitch.tempo;
  const bpm = info.bpm;
  // The key you actually hear, after key shift and (without key lock) tempo.
  const heard = shiftedKey(info.camelot, pitchSemitones(pitch));
  const otherHeard = shiftedKey(other.camelot, pitchSemitones(otherPitch));
  const keyMatch = !!heard && !!otherHeard && keysCompatible(heard.camelot, otherHeard.camelot);
  const matchShift = keyMatchShift(info.camelot, pitch, other.camelot, otherPitch);
  const setShift = (v: number) => api.deck(deck, { type: "setKeyShift", value: Math.max(-12, Math.min(12, v)) });
  const hasKey = !!info.camelot;
  const title = info.meta?.title || (info.loading ? "Загрузка…" : "Перетащите трек сюда");
  return (
    <header className="deck-head">
      <div className="deck-badge">{DECK_NAMES[deck]}</div>
      <div className="deck-title">
        <div className={`title ${info.meta ? "" : "muted"}`} title={info.meta?.path}>
          {title}
        </div>
        <div className="artist">{info.error ? <span className="error">{info.error}</span> : info.meta?.artist || " "}</div>
      </div>
      <div className="deck-key">
        <div className="key-row">
          <button className="key-step" disabled={!info.meta} onClick={() => setShift(Math.round(pitch.keyShift) - 1)} title="Тональность на полтона ниже">
            ♭
          </button>
          <button
            className={`key-badge ${keyMatch ? "match" : ""} ${pitch.keyShift ? "shifted" : ""}`}
            disabled={!hasKey || matchShift == null}
            onClick={() => matchShift != null && setShift(matchShift)}
            title={
              hasKey
                ? `Звучит ${heard?.name ?? ""} (исходно ${info.key ?? "?"}). Клик — Key Match: подогнать тональность к другой деке`
                : undefined
            }
          >
            {heard?.camelot ?? info.meta?.key ?? "—"}
          </button>
          <button className="key-step" disabled={!info.meta} onClick={() => setShift(Math.round(pitch.keyShift) + 1)} title="Тональность на полтона выше">
            ♯
          </button>
        </div>
        <span className="key-name">
          {heard?.name ?? ""}
          {pitch.keyShift !== 0 && (
            <button className="key-shift" onClick={() => setShift(0)} title="Сбросить сдвиг тональности">
              {formatShift(pitch.keyShift)}
            </button>
          )}
        </span>
      </div>
      <div className="deck-bpm">
        <span className="bpm-value">{bpm ? formatBpm(bpm * (1 + tempo)) : info.analyzing ? "…" : "—"}</span>
        <span className="bpm-label">BPM</span>
      </div>
    </header>
  );
}

function DeckTimes({ deck }: { deck: number }) {
  return (
    <div className="deck-times">
      <LiveText
        className="elapsed"
        get={(now) => (live.status?.decks[deck]?.loaded ? formatTime(livePosition(deck, now), true) : "0:00.0")}
      />
      <LiveText
        className="remaining"
        get={(now) => {
          const d = live.status?.decks[deck];
          if (!d?.loaded) return "-0:00.0";
          return "-" + formatTime(d.duration - livePosition(deck, now), true);
        }}
      />
      <LiveText
        className="beat-phase"
        get={(now) => {
          const d = live.status?.decks[deck];
          if (!d?.loaded || !d.bpm) return "";
          const beat = Math.floor((livePosition(deck, now) - d.firstBeat) / (60 / d.bpm));
          const bar = Math.floor(beat / 4) + 1;
          return `${bar}.${(((beat % 4) + 4) % 4) + 1}`;
        }}
      />
    </div>
  );
}

function PitchColumn({ deck }: { deck: number }) {
  const tempo = useStore((s) => s.status?.decks[deck]?.tempo ?? 0);
  const range = useStore((s) => s.deckUi[deck].pitchRange);
  const setDeckUi = useStore((s) => s.setDeckUi);
  const bend = (v: number) => ({
    onPointerDown: () => api.deck(deck, { type: "setBend", value: v }),
    onPointerUp: () => api.deck(deck, { type: "setBend", value: 0 }),
    onPointerLeave: (e: React.PointerEvent) => e.buttons && api.deck(deck, { type: "setBend", value: 0 }),
  });
  return (
    <div className="pitch">
      <button
        className="tiny"
        title="Диапазон питча"
        onClick={() => {
          const i = PITCH_RANGES.indexOf(range);
          setDeckUi(deck, { pitchRange: PITCH_RANGES[(i + 1) % PITCH_RANGES.length] });
        }}
      >
        ±{Math.round(range * 100)}
      </button>
      <Fader
        className="pitch-fader"
        value={Math.max(-range, Math.min(range, tempo))}
        min={-range}
        max={range}
        defaultValue={0}
        inverted
        centerMark
        onChange={(v) => api.deck(deck, { type: "setTempo", value: Math.abs(v) < range * 0.004 ? 0 : v })}
        title="Темп (двойной клик — сброс, Shift — точно)"
      />
      <div className="pitch-value">{formatPitch(tempo)}</div>
      <div className="bend">
        <button className="tiny" {...bend(-0.04)} title="Притормозить">
          −
        </button>
        <button className="tiny" {...bend(0.04)} title="Подогнать">
          +
        </button>
      </div>
    </div>
  );
}

const PAD_PAGES: { id: PadPage; label: string; title: string }[] = [
  { id: "cues", label: "HOT CUE", title: "Пэды: хот-кью" },
  { id: "roll", label: "ROLL", title: "Пэды: луп-ролл (играет, пока пэд зажат)" },
];

function Pads({ deck }: { deck: number }) {
  const page = useStore((s) => s.deckUi[deck].padPage);
  const setDeckUi = useStore((s) => s.setDeckUi);
  return (
    <div className="pad-block">
      <div className="pad-tabs" role="tablist">
        {PAD_PAGES.map((p) => (
          <button
            key={p.id}
            role="tab"
            aria-selected={page === p.id}
            className={`pad-tab ${page === p.id ? "on" : ""}`}
            onClick={() => setDeckUi(deck, { padPage: p.id })}
            title={p.title}
          >
            {p.label}
          </button>
        ))}
      </div>
      {page === "roll" ? <RollPads deck={deck} /> : <HotCues deck={deck} />}
    </div>
  );
}

function HotCues({ deck }: { deck: number }) {
  const cues = useStore(useShallow((s) => s.status?.decks[deck]?.hotCues ?? []));
  const release = (i: number) => api.deck(deck, { type: "hotCueRelease", value: i });
  return (
    <div className="pads">
      {Array.from({ length: 8 }, (_, i) => {
        const set = cues[i] != null;
        return (
          <button
            key={i}
            className={`pad ${set ? "set" : ""}`}
            style={set ? ({ "--pad": HOT_CUE_COLORS[i] } as React.CSSProperties) : undefined}
            onPointerDown={(e) => {
              if (e.button !== 0) return;
              e.currentTarget.setPointerCapture(e.pointerId);
              api.deck(deck, { type: e.shiftKey ? "hotCueDelete" : "hotCue", value: i });
            }}
            onPointerUp={() => release(i)}
            onPointerCancel={() => release(i)}
            onContextMenu={(e) => {
              e.preventDefault();
              api.deck(deck, { type: "hotCueDelete", value: i });
            }}
            title={
              set
                ? `Хот-кью ${i + 1} (Shift/правый клик — удалить; в режиме SLIP играет, пока держишь)`
                : `Поставить хот-кью ${i + 1}`
            }
          >
            {i + 1}
          </button>
        );
      })}
    </div>
  );
}

function RollPads({ deck }: { deck: number }) {
  const roll = useStore((s) => s.status?.decks[deck]?.roll ?? null);
  const held = useRef<number | null>(null);
  const end = (e: React.PointerEvent) => {
    if (held.current !== e.pointerId) return;
    held.current = null;
    api.deck(deck, { type: "loopRollEnd" });
  };
  return (
    <div className="pads">
      {ROLL_SIZES.map((b) => {
        const on = roll != null && (Math.abs(roll - b) < 1e-9 || Math.abs(roll - b * 0.75) < 1e-9);
        return (
          <button
            key={b}
            className={`pad roll ${on ? "on" : ""}`}
            onPointerDown={(e) => {
              if (e.button !== 0) return;
              e.currentTarget.setPointerCapture(e.pointerId);
              held.current = e.pointerId;
              api.deck(deck, { type: "loopRoll", value: e.shiftKey ? b * 0.75 : b });
            }}
            onPointerUp={end}
            onPointerCancel={end}
            title={`Луп-ролл ${beatsLabel(b)} доли, пока держишь; потом трек идёт дальше с того места, где был бы (Shift — ¾)`}
          >
            {beatsLabel(b)}
          </button>
        );
      })}
    </div>
  );
}

function Loops({ deck }: { deck: number }) {
  const loop = useStore(useShallow((s) => s.status?.decks[deck]?.loop ?? null));
  const ui = useStore((s) => s.deckUi[deck]);
  const setDeckUi = useStore((s) => s.setDeckUi);
  const active = !!loop?.active;
  const resize = (f: number) => {
    const b = Math.max(1 / 32, Math.min(128, ui.loopBeats * f));
    setDeckUi(deck, { loopBeats: b });
    if (loop) api.deck(deck, { type: f > 1 ? "loopDouble" : "loopHalve" });
  };
  return (
    <div className="loops">
      <div className="loop-row">
        <button className="small" onClick={() => resize(0.5)} title="Луп ½">
          ½
        </button>
        <button
          className={`small loop-main ${active ? "on" : ""}`}
          onClick={() => api.deck(deck, { type: "autoLoop", value: ui.loopBeats })}
          title="Авто-луп"
        >
          LOOP {beatsLabel(ui.loopBeats)}
        </button>
        <button className="small" onClick={() => resize(2)} title="Луп ×2">
          ×2
        </button>
      </div>
      <div className="loop-row">
        <button className="small" onClick={() => api.deck(deck, { type: "loopIn" })}>
          IN
        </button>
        <button className="small" onClick={() => api.deck(deck, { type: "loopOut" })}>
          OUT
        </button>
        <button
          className={`small ${active ? "on" : ""}`}
          disabled={!loop}
          onClick={() => api.deck(deck, { type: active ? "loopExit" : "reloop" })}
        >
          {active ? "EXIT" : "RELOOP"}
        </button>
      </div>
      <div className="loop-row">
        <button className="small" onClick={() => api.deck(deck, { type: "beatJump", value: -ui.jumpBeats })} title="Прыжок назад">
          ◀
        </button>
        <button
          className="small jump-size"
          onClick={() => {
            const i = JUMP_SIZES.indexOf(ui.jumpBeats);
            setDeckUi(deck, { jumpBeats: JUMP_SIZES[(i + 1) % JUMP_SIZES.length] });
          }}
          title="Размер прыжка (в долях)"
        >
          JUMP {ui.jumpBeats}
        </button>
        <button className="small" onClick={() => api.deck(deck, { type: "beatJump", value: ui.jumpBeats })} title="Прыжок вперёд">
          ▶
        </button>
      </div>
    </div>
  );
}

function Transport({ deck }: { deck: number }) {
  const s = useStore(
    useShallow((st) => {
      const d = st.status?.decks[deck];
      return {
        loaded: !!d?.loaded,
        playing: !!d?.playing,
        sync: !!d?.sync,
        quantize: d?.quantize ?? true,
        keyLock: !!d?.keyLock,
        slip: !!d?.slip,
        slipping: d?.slipPosition != null,
        atCue: !!d && !d.playing && Math.abs(d.position - d.cue) < 0.01,
        hasGrid: d?.bpm != null,
      };
    }),
  );
  const vinyl = useStore((st) => st.deckUi[deck].vinyl);
  const setDeckUi = useStore((st) => st.setDeckUi);
  return (
    <div className="transport">
      <button
        className={`big cue ${s.atCue && s.loaded ? "on" : ""}`}
        onPointerDown={(e) => {
          e.currentTarget.setPointerCapture(e.pointerId);
          api.deck(deck, { type: "cueDown" });
        }}
        onPointerUp={() => api.deck(deck, { type: "cueUp" })}
      >
        CUE
      </button>
      <button
        className={`big play ${s.playing ? "on" : s.loaded ? "ready" : ""}`}
        onClick={() => api.deck(deck, { type: "togglePlay" })}
      >
        {s.playing ? "❚❚" : "▶"}
      </button>
      <button
        className={`big sync ${s.sync ? "on" : ""}`}
        disabled={!s.hasGrid}
        onClick={() => api.deck(deck, { type: "setSync", value: !s.sync })}
        title="Синхронизировать темп и фазу с другой декой"
      >
        SYNC
      </button>
      <div className="transport-opts">
        <button
          className={`tiny ${s.slip ? "on" : ""} ${s.slipping ? "engaged" : ""}`}
          onClick={() => api.deck(deck, { type: "setSlip", value: !s.slip })}
          title={`Slip (${SLIP_KEYS[deck]}): скретч, хот-кью и лупы временные, трек идёт дальше в фоне`}
        >
          SLIP
        </button>
        <button
          className={`tiny ${s.keyLock ? "on" : ""}`}
          onClick={() => api.deck(deck, { type: "setKeyLock", value: !s.keyLock })}
          title={`Key Lock (${KEY_LOCK_KEYS[deck]}): темп меняется, тональность — нет`}
        >
          KEY
        </button>
        <button
          className={`tiny ${s.quantize ? "on" : ""}`}
          onClick={() => api.deck(deck, { type: "setQuantize", value: !s.quantize })}
          title="Квантизация: кью и лупы прилипают к долям"
        >
          Q
        </button>
        <button className={`tiny ${vinyl ? "on" : ""}`} onClick={() => setDeckUi(deck, { vinyl: !vinyl })} title="Режим джога: винил (скретч) / CD">
          VINYL
        </button>
        <button className="tiny" onClick={() => api.eject(deck)} disabled={s.playing} title="Выгрузить трек">
          ⏏
        </button>
      </div>
    </div>
  );
}

export function Deck({ deck }: { deck: number }) {
  const dropTarget = useStore((s) => s.drag != null);
  return (
    <section
      className={`deck deck-${deck === 0 ? "left" : "right"} ${dropTarget ? "drop-ready" : ""}`}
      data-deck={deck}
      style={{ "--deck": DECK_COLORS[deck] } as React.CSSProperties}
    >
      <DeckHeader deck={deck} />
      <Overview deck={deck} />
      <DeckTimes deck={deck} />
      <div className="deck-body">
        <PitchColumn deck={deck} />
        <JogWheel deck={deck} />
        <div className="deck-controls">
          <Pads deck={deck} />
          <Loops deck={deck} />
        </div>
      </div>
      <Transport deck={deck} />
    </section>
  );
}
