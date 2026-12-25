import { useEffect, useRef, useState } from "react";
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
import { inUse, shows } from "../lib/look";
import {
  CUE_LOOP_SIZES,
  currentSlice,
  JUMP_PADS,
  KEYCUE_PAGES,
  LOOP_SIZES,
  PAD_PAGES,
  padHandlers,
  SLICE_STEPS,
} from "../lib/pads";
import { emptyPadHelp, REC_BEATS } from "../lib/sampler";
import { DECK_COLORS, DECK_NAMES, live, trackPosition, useStore, type PadPage } from "../lib/store";
import { LinkDrop, useDeckLinks } from "./DeckLinks";
import { Fader } from "./Fader";
import { FxRack } from "./FxRack";
import { GridEditor } from "./GridEditor";
import { JogWheel } from "./JogWheel";
import { Overview } from "./Overview";
import { PhraseText } from "./PhraseMeter";
import { BankPads, BankParams, ScratchPads, ScratchParams } from "./ScratchPads";
import { UserPadEditor } from "./UserPadEditor";
import { hotCueColor, hotCueName } from "./waveDraw";
import { MediaTags } from "../video/VideoPanel";
import { useDownloads, type Download } from "../lib/downloads";
import { beatAt } from "../lib/grid";
import { adviceLine, barsLabel, countdown, whyText } from "../lib/mixTiming";
import { useMix } from "../lib/mixwatch";
import { hasCode, modeOf, NEEDS_CODE, nextMode } from "../lib/timecodeInfo";
import { patchTimecode } from "../lib/timecodeLearn";
import type { MixAdvice } from "../lib/types";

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

/** A download on its way to this deck. */
function DeckDownload({ job, loaded }: { job: Download; loaded: boolean }) {
  const pct = `${Math.round(job.progress)}%`;
  const text = job.phase === "convert" || job.phase === "place" ? "обрабатываю…" : loaded ? `далее сюда: ${job.label} · ${pct}` : `${pct} · ${job.label}`;
  return (
    <span className="deck-dl" title={`Скачивается: ${job.label}`}>
      ⬇ {text}
      <button className="deck-dl-x" title="Остановить загрузку" onClick={() => api.downloadCancel(job.id).catch((e) => useStore.getState().notify(String(e)))}>
        ✕
      </button>
    </span>
  );
}

function DeckHeader({ deck }: { deck: number }) {
  const info = useStore((s) => s.decks[deck]);
  const other = useStore((s) => s.decks[deck ^ 1]);
  const pitch = usePitch(deck);
  const otherPitch = usePitch(deck ^ 1);
  const tempo = pitch.tempo;
  const bpm = info.bpm;
  // The key you actually hear, after key shift and (without key lock) tempo.
  const heard = shiftedKey(info.camelot, pitchSemitones(pitch));
  const otherHeard = shiftedKey(other.camelot, pitchSemitones(otherPitch));
  const keyMatch = !!heard && !!otherHeard && keysCompatible(heard.camelot, otherHeard.camelot);
  const matchShift = keyMatchShift(info.camelot, pitch, other.camelot, otherPitch);
  const setShift = (v: number) => api.deck(deck, { type: "setKeyShift", value: Math.max(-12, Math.min(12, v)) });
  const hasKey = !!info.camelot;
  const layout = useStore((s) => s.look.layout);
  const keySteps = shows(layout, "keyShift", inUse.keyShift(pitch.keyShift));
  const gridEdit = useStore((s) => s.deckUi[deck].gridEdit);
  const setDeckUi = useStore((s) => s.setDeckUi);
  const incoming = useDownloads((s) => Object.values(s.jobs).find((j) => j.state === "running" && j.deck === deck) ?? null);
  const title = info.meta?.title || (info.loading ? "Загрузка…" : "Перетащите трек или вставьте ссылку");
  const links = useDeckLinks(deck);
  return (
    <header className="deck-head" onContextMenu={(e) => !(e.target as Element).closest(".ctx-menu") && links.open(e.clientX, e.clientY)}>
      <div className="deck-badge">{DECK_NAMES[deck]}</div>
      <div className="deck-title">
        <div className={`title ${info.meta ? "" : "muted"}`} title={info.meta?.path}>
          {title}
        </div>
        <div className="artist">
          {info.error ? <span className="deck-artist error">{info.error}</span> : (info.meta?.artist || !incoming) && <span className="deck-artist">{info.meta?.artist || " "}</span>}
          {incoming && <DeckDownload job={incoming} loaded={!!info.meta} />}
          <MediaTags deck={deck} trackId={info.meta ? info.trackId : null} />
        </div>
      </div>
      {links.button}
      <div className="deck-key">
        <div className="key-row">
          {keySteps && (
            <button className="key-step" disabled={!info.meta} onClick={() => setShift(Math.round(pitch.keyShift) - 1)} title="Тональность на полтона ниже">
              ♭
            </button>
          )}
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
          {keySteps && (
            <button className="key-step" disabled={!info.meta} onClick={() => setShift(Math.round(pitch.keyShift) + 1)} title="Тональность на полтона выше">
              ♯
            </button>
          )}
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
      <button
        className={`deck-bpm ${gridEdit ? "open" : ""}`}
        disabled={!info.meta}
        onClick={() => setDeckUi(deck, { gridEdit: !gridEdit })}
        title={`Редактор сетки: BPM, TAP, сдвиг сетки и такта, якоря${info.gridEdited ? ". Сетка поправлена вручную" : ""}${info.anchors.length >= 2 ? ". Плавающая сетка: BPM там, где плейхед" : ""}`}
      >
        {bpm && info.anchors.length >= 2 ? (
          // Floating grid: the tempo where the playhead is.
          <LiveText className="bpm-value" get={() => formatBpm((live.status?.decks[deck]?.bpm ?? bpm) * (1 + tempo))} />
        ) : (
          <span className="bpm-value">{bpm ? formatBpm(bpm * (1 + tempo)) : info.analyzing ? "…" : "—"}</span>
        )}
        <span className="bpm-label">{info.gridEdited ? "BPM ✎" : "BPM"}</span>
      </button>
      <LinkDrop deck={deck} />
      {links.menu}
    </header>
  );
}

/** Beats on the deck's grid from `t0` to `t1` seconds (null: no grid). */
function beatsBetween(deck: number, t0: number, t1: number): number | null {
  const info = useStore.getState().decks[deck];
  if (info.bpm != null && info.anchors.length >= 2) {
    const g = { bpm: info.bpm, firstBeat: info.firstBeat, anchors: info.anchors };
    return beatAt(g, t1) - beatAt(g, t0);
  }
  const bpm = live.status?.decks[deck]?.bpm || info.bpm;
  return bpm ? ((t1 - t0) * bpm) / 60 : null;
}

/** Countdown to the mix out of this deck: time while it is far, bars once
 * close, then now and late. Updated per frame without re-rendering React.
 * A click opens the transition editor for the two tracks. `more`: B's tempo
 * and key against A. */
function MixOutChip({ deck, a, more }: { deck: number; a: MixAdvice; more: string }) {
  const ref = useRef<HTMLButtonElement>(null);
  const last = useRef("");
  const at = formatTime(a.outAt);
  useAnimationFrame((now) => {
    const el = ref.current;
    const d = live.status?.decks[deck];
    if (!el || !d?.loaded) return;
    const pos = trackPosition(deck, now);
    const beats = pos < a.outAt ? beatsBetween(deck, pos, a.outAt) : null;
    const c = countdown(a.outAt, a.len, pos, d.tempo, beats == null ? null : beats / 4);
    // Far off, the chip also says the second the mix starts at.
    const text = c.kind === "secs" ? `${c.text} · ${at}` : c.text;
    if (text !== last.current) {
      el.textContent = text;
      last.current = text;
    }
    if (el.dataset.kind !== c.kind) el.dataset.kind = c.kind;
  });
  const len = a.bars != null ? barsLabel(a.bars * 4) : a.mode === "cut" || a.len < 0.5 ? "без наложения" : `${Math.round(a.len)} с`;
  const to = a.to;
  return (
    <button
      ref={ref}
      className={`mx-count ${to ? "" : "mx-alone"}`}
      title={`Переход с ${formatTime(a.outAt)} (${whyText(a.whyOut, "out")}), ${len}.${more ? ` ${more}.` : ""}${to ? " Щелчок — редактор перехода" : ""}`}
      onClick={() => to && useStore.setState({ editing: { kind: "transition", from: a.from, to } })}
    />
  );
}

/** The planned mix on this deck: a countdown on the deck mixed from, the
 * entry point on the deck mixed into (a click puts the deck there). Shown
 * only while the plan is for the tracks loaded (the store keeps an ejected
 * track's info, so the engine must hold it too). */
function MixChip({ deck }: { deck: number }) {
  const path = useStore((s) => s.decks[deck].meta?.path ?? null);
  const held = useStore((s) => {
    const d = s.status?.decks[deck];
    return !!d?.loaded && d.trackId === s.decks[deck].trackId;
  });
  const playing = useStore((s) => !!s.status?.decks[deck]?.playing);
  const side = useMix((m) => (m.from === deck ? "from" : m.to === deck ? "to" : null));
  const a = useMix((m) => (m.from === deck || m.to === deck ? m.advice : null));
  // The Key Lock hint is left out while B's Key Lock is on.
  const toDeck = useMix((m) => m.to);
  const lockB = useStore((s) => toDeck != null && !!s.status?.decks[toDeck]?.keyLock);
  if (!a || !path || !held) return null;
  const more = adviceLine(a, lockB);
  if (side === "from") return a.from === path ? <MixOutChip deck={deck} a={a} more={more} /> : null;
  if (a.to !== path || a.inAt == null) return null;
  const at = a.inAt;
  const t = formatTime(at);
  return (
    <button
      className="mx-entry"
      disabled={playing}
      title={`Поставить на ${t}${a.whyIn ? `: ${whyText(a.whyIn, "in")}` : ""}.${more ? ` ${more}.` : ""}${playing ? " Пока дека играет, недоступно" : ""}`}
      onClick={() => api.deck(deck, { type: "seek", value: at })}
    >
      ⤓ вход {t}
    </button>
  );
}

function DeckTimes({ deck }: { deck: number }) {
  return (
    <div className="deck-times">
      <LiveText
        className="elapsed"
        get={(now) => (live.status?.decks[deck]?.loaded ? formatTime(trackPosition(deck, now), true) : "0:00.0")}
      />
      <LiveText
        className="remaining"
        get={(now) => {
          const d = live.status?.decks[deck];
          if (!d?.loaded) return "-0:00.0";
          return "-" + formatTime(d.duration - trackPosition(deck, now), true);
        }}
      />
      <LiveText
        className="beat-phase"
        get={(now) => {
          const d = live.status?.decks[deck];
          if (!d?.loaded || !d.bpm) return "";
          const beat = Math.floor((trackPosition(deck, now) - d.firstBeat) / (60 / d.bpm));
          const bar = Math.floor(beat / 4) + 1;
          return `${bar}.${(((beat % 4) + 4) % 4) + 1}`;
        }}
      />
      <PhraseText deck={deck} />
      <MixChip deck={deck} />
    </div>
  );
}

function PitchColumn({ deck }: { deck: number }) {
  const tempo = useStore((s) => s.status?.decks[deck]?.tempo ?? 0);
  const range = useStore((s) => s.deckUi[deck].pitchRange);
  const setDeckUi = useStore((s) => s.setDeckUi);
  // Timecode vinyl: the record sets the tempo.
  const dvs = useStore((s) => s.status?.decks[deck]?.timecode != null);
  const signal = useStore((s) => (s.status?.decks[deck]?.timecodeLevel ?? 0) > 0.01);
  const bend = (v: number) => ({
    onPointerDown: () => api.deck(deck, { type: "setBend", value: v }),
    onPointerUp: () => api.deck(deck, { type: "setBend", value: 0 }),
    onPointerLeave: (e: React.PointerEvent) => e.buttons && api.deck(deck, { type: "setBend", value: 0 }),
  });
  return (
    <div className={`pitch ${dvs ? "dvs" : ""}`}>
      {dvs ? (
        <DvsBadge deck={deck} signal={signal} />
      ) : (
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
      )}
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

/** The deck is on timecode vinyl: how, and a click for the next mode. */
function DvsBadge({ deck, signal }: { deck: number; signal: boolean }) {
  const mode = useStore((s) => s.status?.decks[deck]?.timecodeMode ?? "relative");
  const code = useStore((s) => !!s.timecodeDecks[deck] && hasCode(s.timecodeDecks[deck]));
  const next = () => {
    const { notify } = useStore.getState();
    if (!code) return notify(NEEDS_CODE);
    const to = nextMode(mode);
    api.timecodeMode(deck, to).then(
      () => patchTimecode(deck, { mode: to }),
      (e) => notify(String(e)),
    );
  };
  const { label, short, help } = modeOf(mode);
  return (
    <button
      className={`dvs-badge ${signal ? "on" : ""}`}
      onClick={next}
      title={`${signal ? "Деку играет пластинка (таймкод): темп и направление — с неё" : "Таймкод включён, но сигнала нет: игла поднята или вертушка стоит"}.\nРежим «${label}»: ${help}.${
        code ? `\nЩелчок — «${modeOf(nextMode(mode)).label}»` : ""
      }`}
    >
      {short}
    </button>
  );
}

/** Press and release handlers for one pad: acts on pointer down, releases on
 *  pointer up (also when the pointer leaves the window). */
/** `slot`: the block's own page. Keys and controllers play the first one's. */
function Pads({ deck, slot = "padPage" }: { deck: number; slot?: "padPage" | "padPage2" }) {
  const page = useStore((s) => s.deckUi[deck][slot]);
  const more = useStore((s) => shows(s.look.layout, "padParams", false));
  const setDeckUi = useStore((s) => s.setDeckUi);
  const [menu, setMenu] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const idx = PAD_PAGES.findIndex((p) => p.id === page);
  const info = PAD_PAGES[idx];
  const go = (d: number) => setDeckUi(deck, { [slot]: PAD_PAGES[(idx + d + PAD_PAGES.length) % PAD_PAGES.length].id });

  // Close the page menu on any click outside it.
  useEffect(() => {
    if (!menu) return;
    const close = (e: PointerEvent) => {
      if (!box.current?.contains(e.target as Node)) setMenu(false);
    };
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [menu]);

  return (
    <div className="pad-block" ref={box}>
      <div className="pad-head">
        {more && (
          <button className="pad-nav" onClick={() => go(-1)} title="Предыдущая страница пэдов" aria-label="Предыдущая страница пэдов">
            ‹
          </button>
        )}
        <button className="pad-page" onClick={() => setMenu(!menu)} title={info.help} aria-haspopup="menu" aria-expanded={menu}>
          {info.label} ▾
        </button>
        {more && (
          <button className="pad-nav" onClick={() => go(1)} title="Следующая страница пэдов" aria-label="Следующая страница пэдов">
            ›
          </button>
        )}
        {more && <PadParams deck={deck} page={page} />}
      </div>
      {menu && (
        <div className="pad-menu" role="menu">
          {PAD_PAGES.map((p) => (
            <button
              key={p.id}
              role="menuitemradio"
              aria-checked={p.id === page}
              className={p.id === page ? "on" : ""}
              onClick={() => {
                setDeckUi(deck, { [slot]: p.id });
                setMenu(false);
              }}
              title={p.help}
            >
              {p.label}
            </button>
          ))}
        </div>
      )}
      {page === "cues" && <HotCues deck={deck} />}
      {page === "cueloop" && <CueLoopPads deck={deck} />}
      {page === "keycue" && <KeycuePads deck={deck} />}
      {page === "roll" && <RollPads deck={deck} />}
      {page === "loop" && <LoopPads deck={deck} />}
      {page === "saved" && <SavedLoopPads deck={deck} />}
      {page === "jump" && <JumpPads deck={deck} />}
      {page === "slicer" && <SlicerPads deck={deck} />}
      {page === "sampler" && <SamplerPads deck={deck} />}
      {page === "scratch" && <ScratchPads deck={deck} />}
      {page === "scratch_bank" && <BankPads deck={deck} />}
      {page === "user" && <UserPads deck={deck} />}
    </div>
  );
}

/** The "own" page: each pad runs a script; right click edits it. */
function UserPads({ deck }: { deck: number }) {
  const pads = useStore((s) => s.userPads);
  const lights = useStore(useShallow((s) => s.padLights[deck] ?? []));
  const [editing, setEditing] = useState<number | null>(null);
  return (
    <>
      <div className="pads">
        {Array.from({ length: 8 }, (_, i) => {
          const p = pads[i];
          return (
            <button
              key={i}
              className={`pad user-pad ${lights[i] ? "on" : ""}`}
              style={{ "--pad": DECK_COLORS[deck] } as React.CSSProperties}
              {...padHandlers(deck, "user", i)}
              onContextMenu={(e) => {
                e.preventDefault();
                setEditing(i);
              }}
              title={p ? `${p.label}: ${p.script}\nПравый клик — изменить` : "Правый клик — изменить"}
            >
              {p?.label || i + 1}
            </button>
          );
        })}
      </div>
      {editing != null && <UserPadEditor index={editing} deck={deck} onClose={() => setEditing(null)} />}
    </>
  );
}

/** Next value in `list` after `v` (Shift: before it). */
function cycle<T>(list: T[], v: T, back: boolean) {
  const i = list.indexOf(v);
  return list[(i + (back ? -1 : 1) + list.length) % list.length];
}

/** The page's own settings, right of its name. */
function PadParams({ deck, page }: { deck: number; page: PadPage }) {
  const ui = useStore((s) => s.deckUi[deck]);
  const cueSet = useStore((s) => s.status?.decks[deck]?.hotCues[ui.keycueCue] != null);
  const labels = useStore((s) => s.decks[deck].hotLabels);
  const setDeckUi = useStore((s) => s.setDeckUi);
  const samplerRec = useStore((s) => s.samplerUi.recBeats);
  const setSamplerUi = useStore((s) => s.setSamplerUi);
  switch (page) {
    case "slicer":
      return (
        <button
          className="pad-param"
          onClick={(e) => setDeckUi(deck, { sliceBeats: cycle(SLICE_STEPS, ui.sliceBeats, e.shiftKey) })}
          title="Длина шага слайсера в долях (Shift — назад)"
        >
          STEP {beatsLabel(ui.sliceBeats)}
        </button>
      );
    case "cueloop":
      return (
        <button
          className="pad-param"
          onClick={(e) => setDeckUi(deck, { cueLoopBeats: cycle(CUE_LOOP_SIZES, ui.cueLoopBeats, e.shiftKey) })}
          title="Длина лупа в долях (Shift — назад)"
        >
          LOOP {beatsLabel(ui.cueLoopBeats)}
        </button>
      );
    case "sampler":
      return (
        <button
          className="pad-param"
          onClick={(e) => setSamplerUi({ recBeats: cycle(REC_BEATS, samplerRec, e.shiftKey) })}
          title="Сколько долей записывает пустой пэд, если луп не включён (Shift — назад). Включённый луп записывается целиком"
        >
          REC {beatsLabel(samplerRec)}
        </button>
      );
    case "scratch":
      return <ScratchParams deck={deck} />;
    case "scratch_bank":
      return <BankParams />;
    case "keycue": {
      const range = `${formatShift(ui.keycueBase)}…${formatShift(ui.keycueBase + 7)}`;
      return (
        <>
          <button
            className={`pad-param ${cueSet ? "tinted" : ""}`}
            style={cueSet ? ({ "--pad": hotCueColor(labels, ui.keycueCue) } as React.CSSProperties) : undefined}
            onClick={(e) => setDeckUi(deck, { keycueCue: (ui.keycueCue + (e.shiftKey ? 7 : 1)) % 8 })}
            title="Какой хот-кью играют пэды (Shift — назад). Если он пуст, первый пэд его поставит"
          >
            CUE{ui.keycueCue + 1}
          </button>
          <button
            className="pad-param"
            onClick={(e) => setDeckUi(deck, { keycueBase: cycle(KEYCUE_PAGES, ui.keycueBase, e.shiftKey) })}
            title="Диапазон тональностей на пэдах (Shift — назад)"
          >
            {range}
          </button>
        </>
      );
    }
    default:
      return null;
  }
}

/** The active sampler bank on the deck's pads; an empty pad records from
 *  this deck. */
function SamplerPads({ deck }: { deck: number }) {
  const bank = useStore((s) => (s.sampler ? s.sampler.banks[s.sampler.active] : null));
  const playing = useStore(useShallow((s) => s.status?.sampler.playing ?? []));
  return (
    <div className="pads">
      {Array.from({ length: 8 }, (_, i) => {
        const p = bank?.pads[i] ?? null;
        const rec = !p && bank && !bank.builtIn;
        return (
          <button
            key={i}
            className={`pad sampler-pad ${p ? "set" : ""} ${playing[i] ? "on" : ""} ${rec ? "rec" : ""}`}
            style={p ? ({ "--pad": p.color ?? "var(--sampler)" } as React.CSSProperties) : undefined}
            {...padHandlers(deck, "sampler", i)}
            title={p ? `${p.name} (Shift — стоп)` : emptyPadHelp(bank?.builtIn ?? true, deck)}
          >
            {rec ? "REC" : i + 1}
          </button>
        );
      })}
    </div>
  );
}

/** A hot cue's name, or its number when it has none (the pads are narrow:
 *  the number is in the tooltip, and in where the pad is). */
function CueCaption({ i, name }: { i: number; name: string }) {
  return name ? <span className="pad-name">{name}</span> : <>{i + 1}</>;
}

function HotCues({ deck }: { deck: number }) {
  const cues = useStore(useShallow((s) => s.status?.decks[deck]?.hotCues ?? []));
  const labels = useStore((s) => s.decks[deck].hotLabels);
  return (
    <div className="pads">
      {Array.from({ length: 8 }, (_, i) => {
        const set = cues[i] != null;
        const name = set ? hotCueName(labels, i) : "";
        return (
          <button
            key={i}
            className={`pad ${set ? "set" : ""} ${name ? "named" : ""}`}
            style={set ? ({ "--pad": hotCueColor(labels, i) } as React.CSSProperties) : undefined}
            {...padHandlers(deck, "cues", i)}
            onContextMenu={(e) => {
              e.preventDefault();
              api.deck(deck, { type: "hotCueDelete", value: i });
            }}
            title={
              set
                ? `Хот-кью ${i + 1}${name ? ` «${name}»` : ""} (Shift/правый клик — удалить; в режиме SLIP играет, пока держишь)`
                : `Поставить хот-кью ${i + 1}`
            }
          >
            <CueCaption i={i} name={name} />
          </button>
        );
      })}
    </div>
  );
}

function CueLoopPads({ deck }: { deck: number }) {
  // Flat numbers, so the pads only re-render when something changes.
  const f = useStore(
    useShallow((st) => {
      const d = st.status?.decks[deck];
      const out: number[] = [];
      for (let i = 0; i < 8; i++) out.push(d?.hotCues[i] ?? NaN);
      out.push(d?.loop?.active ? d.loop.start : NaN);
      return out;
    }),
  );
  const beats = useStore((s) => s.deckUi[deck].cueLoopBeats);
  const labels = useStore((s) => s.decks[deck].hotLabels);
  return (
    <div className="pads">
      {Array.from({ length: 8 }, (_, i) => {
        const set = !Number.isNaN(f[i]);
        const on = set && Math.abs(f[8] - f[i]) < 1e-3;
        const name = set ? hotCueName(labels, i) : "";
        return (
          <button
            key={i}
            className={`pad ${set ? "set" : ""} ${on ? "on" : ""} ${name ? "named" : ""}`}
            style={set ? ({ "--pad": hotCueColor(labels, i) } as React.CSSProperties) : undefined}
            {...padHandlers(deck, "cueloop", i)}
            onContextMenu={(e) => {
              e.preventDefault();
              api.deck(deck, { type: "hotCueDelete", value: i });
            }}
            title={
              set
                ? `Прыгнуть к хот-кью ${i + 1} и зациклить ${beatsLabel(beats)} доли (Shift — пока держишь, правый клик — удалить кью)`
                : `Поставить хот-кью ${i + 1} здесь и зациклить ${beatsLabel(beats)} доли`
            }
          >
            <CueCaption i={i} name={name} />
          </button>
        );
      })}
    </div>
  );
}

function KeycuePads({ deck }: { deck: number }) {
  const ui = useStore(useShallow((s) => ({ cue: s.deckUi[deck].keycueCue, base: s.deckUi[deck].keycueBase })));
  const set = useStore((s) => s.status?.decks[deck]?.hotCues[ui.cue] != null);
  const shift = useStore((s) => Math.round(s.status?.decks[deck]?.keyShift ?? 0));
  const labels = useStore((s) => s.decks[deck].hotLabels);
  return (
    <div className="pads">
      {Array.from({ length: 8 }, (_, i) => {
        const st = ui.base + i;
        return (
          <button
            key={i}
            className={`pad beats ${set ? "set" : ""} ${shift === st ? "on" : ""}`}
            style={set ? ({ "--pad": hotCueColor(labels, ui.cue) } as React.CSSProperties) : undefined}
            {...padHandlers(deck, "keycue", i)}
            title={`Хот-кью ${ui.cue + 1} в тональности ${formatShift(st)} полутонов${set ? "" : " (кью пуст — пэд поставит его здесь)"}`}
          >
            {formatShift(st)}
          </button>
        );
      })}
    </div>
  );
}

function RollPads({ deck }: { deck: number }) {
  const roll = useStore((s) => s.status?.decks[deck]?.roll ?? null);
  return (
    <div className="pads">
      {ROLL_SIZES.map((b, i) => {
        const on = roll != null && (Math.abs(roll - b) < 1e-9 || Math.abs(roll - b * 0.75) < 1e-9);
        return (
          <button
            key={b}
            className={`pad beats ${on ? "on" : ""}`}
            {...padHandlers(deck, "roll", i)}
            title={`Луп-ролл ${beatsLabel(b)} доли, пока держишь; потом трек идёт дальше с того места, где был бы (Shift — ¾)`}
          >
            {beatsLabel(b)}
          </button>
        );
      })}
    </div>
  );
}

/** Length of the deck's loop in beats, if it is running. */
function useActiveLoopBeats(deck: number) {
  return useStore((s) => {
    const d = s.status?.decks[deck];
    if (!d?.loop?.active) return null;
    return (d.loop.end - d.loop.start) / (60 / (d.bpm ?? 120));
  });
}

function LoopPads({ deck }: { deck: number }) {
  const beats = useActiveLoopBeats(deck);
  return (
    <div className="pads">
      {LOOP_SIZES.map((b, i) => (
        <button
          key={b}
          className={`pad beats ${beats != null && Math.abs(beats - b) < 1e-3 ? "on" : ""}`}
          {...padHandlers(deck, "loop", i)}
          title={`Луп ${beatsLabel(b)} доли (повторный клик — выключить)`}
        >
          {beatsLabel(b)}
        </button>
      ))}
    </div>
  );
}

function SavedLoopPads({ deck }: { deck: number }) {
  // Flat numbers, so the pads only re-render when something changes.
  const f = useStore(
    useShallow((st) => {
      const d = st.status?.decks[deck];
      const out: number[] = [];
      for (let i = 0; i < 8; i++) out.push(d?.savedLoops[i]?.start ?? NaN, d?.savedLoops[i]?.end ?? NaN);
      out.push(d?.loop?.active ? d.loop.start : NaN, d?.loop?.active ? d.loop.end : NaN, d?.bpm ?? 120);
      return out;
    }),
  );
  const beat = 60 / f[18];
  return (
    <div className="pads">
      {Array.from({ length: 8 }, (_, i) => {
        const l = Number.isNaN(f[i * 2]) ? null : { start: f[i * 2], end: f[i * 2 + 1] };
        const on = !!l && Math.abs(f[16] - l.start) < 1e-3 && Math.abs(f[17] - l.end) < 1e-3;
        return (
          <button
            key={i}
            className={`pad beats ${l ? "set saved" : ""} ${on ? "on" : ""}`}
            {...padHandlers(deck, "saved", i)}
            onContextMenu={(e) => {
              e.preventDefault();
              api.deck(deck, { type: "savedLoopDelete", value: i });
            }}
            title={
              l
                ? `Луп ${i + 1}: ${beatsLabel(Math.round(((l.end - l.start) / beat) * 1000) / 1000)} доли с ${formatTime(l.start, true)}. Клик — взвести, Shift — прыгнуть, правый клик — удалить`
                : `Сохранить текущий луп в слот ${i + 1} (если лупа нет — новый на 4 доли)`
            }
          >
            {l ? beatsLabel(Math.round(((l.end - l.start) / beat) * 1000) / 1000) : "+"}
          </button>
        );
      })}
    </div>
  );
}

function JumpPads({ deck }: { deck: number }) {
  return (
    <div className="pads">
      {JUMP_PADS.map((b, i) => (
        <button key={b} className="pad beats" {...padHandlers(deck, "jump", i)} title={`Прыжок ${b < 0 ? "назад" : "вперёд"} на ${Math.abs(b)} доли`}>
          {b < 0 ? `◀ ${-b}` : `${b} ▶`}
        </button>
      ))}
    </div>
  );
}

function SlicerPads({ deck }: { deck: number }) {
  const step = useStore((s) => s.deckUi[deck].sliceBeats);
  const current = useStore((s) => {
    const d = s.status?.decks[deck];
    return d?.loaded ? currentSlice(d, step) : -1;
  });
  const held = useStore((s) => s.status?.decks[deck]?.slice ?? null);
  return (
    <div className="pads">
      {Array.from({ length: 8 }, (_, i) => (
        <button
          key={i}
          className={`pad slice ${current === i ? "current" : ""} ${held === i ? "on" : ""}`}
          {...padHandlers(deck, "slicer", i)}
          title={`Шаг ${i + 1}: зациклить, пока держишь`}
        >
          {i + 1}
        </button>
      ))}
    </div>
  );
}

function Loops({ deck }: { deck: number }) {
  const loop = useStore(useShallow((s) => s.status?.decks[deck]?.loop ?? null));
  const ui = useStore((s) => s.deckUi[deck]);
  const setDeckUi = useStore((s) => s.setDeckUi);
  const active = !!loop?.active;
  const more = useStore((s) => shows(s.look.layout, "loops", inUse.loops(s.status?.decks[deck])));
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
      {more && <LoopRows deck={deck} loop={!!loop} active={active} />}
    </div>
  );
}

/** IN, OUT, RELOOP and the jumps. */
function LoopRows({ deck, loop, active }: { deck: number; loop: boolean; active: boolean }) {
  const jump = useStore((s) => s.deckUi[deck].jumpBeats);
  const jumps = useStore((s) => shows(s.look.layout, "jump", false));
  const setDeckUi = useStore((s) => s.setDeckUi);
  return (
    <>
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
      {jumps && (
        <div className="loop-row">
          <button className="small" onClick={() => api.deck(deck, { type: "beatJump", value: -jump })} title="Прыжок назад">
            ◀
          </button>
          <button
            className="small jump-size"
            onClick={() => {
              const i = JUMP_SIZES.indexOf(jump);
              setDeckUi(deck, { jumpBeats: JUMP_SIZES[(i + 1) % JUMP_SIZES.length] });
            }}
            title="Размер прыжка (в долях)"
          >
            JUMP {jump}
          </button>
          <button className="small" onClick={() => api.deck(deck, { type: "beatJump", value: jump })} title="Прыжок вперёд">
            ▶
          </button>
        </div>
      )}
    </>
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
  const opts = useStore((st) => shows(st.look.layout, "transportOpts", inUse.transportOpts(s, vinyl)));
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
      {opts && (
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
      )}
    </div>
  );
}

const STEM_LABELS = ["Вокал", "Мелодия", "Бас", "Бочка", "Хэт"];
const ALL_STEMS = [1, 1, 1, 1, 1];

/** The track's parts: click mutes or brings one back, Shift+click plays it
 * alone, the wheel sets its level. */
function Stems({ deck }: { deck: number }) {
  const s = useStore(
    useShallow((st) => {
      const d = st.status?.decks[deck];
      return { loaded: !!d?.loaded, ready: !!d?.stems, trackId: d?.trackId ?? 0, gains: (d?.stemGains ?? ALL_STEMS).join(",") };
    }),
  );
  const mode = useStore((st) => st.stemsMode);
  const ev = useStore((st) => st.stems[deck]);
  const layout = useStore((st) => st.look.layout);
  if (mode === "off") return null;
  const gains = s.gains.split(",").map(Number);
  if (!shows(layout, "stems", inUse.stems(gains))) return null;
  const mine = ev && ev.trackId === s.trackId ? ev : null;
  const working = !s.ready && mine?.state === "working";
  const long = mine?.state === "long";
  const set = (g: number[]) => api.deck(deck, { type: "setStemGains", value: g });
  const click = (i: number, solo: boolean) => {
    if (solo) {
      const only = gains.map((_, j) => (j === i ? 1 : 0));
      set(gains.every((g, j) => g === only[j]) ? ALL_STEMS : only);
    } else {
      set(gains.map((g, j) => (j === i ? (g > 0 ? 0 : 1) : g)));
    }
  };
  const wheel = (i: number, dy: number) => {
    const v = Math.min(1, Math.max(0, Math.round((gains[i] + (dy < 0 ? 0.1 : -0.1)) * 10) / 10));
    if (v !== gains[i]) set(gains.map((g, j) => (j === i ? v : g)));
  };
  const status = long
    ? "Трек длиннее 20 минут: на стемы не делится"
    : working
      ? `Стемы готовятся… ${Math.round((mine?.progress ?? 0) * 100)} %`
      : !s.ready && s.loaded
        ? mode === "demand"
          ? "Стемы приготовятся по первому нажатию"
          : "Стемы ещё не готовы"
        : "Щелчок — убрать или вернуть, Shift+щелчок — только этот, колесо — громкость";
  return (
    <div className={`stems-row ${s.ready ? "" : "waiting"}`} title={status}>
      {STEM_LABELS.map((label, i) => (
        <button
          key={label}
          className={`stem ${gains[i] > 0 ? "on" : ""}`}
          style={{ "--lv": gains[i] } as React.CSSProperties}
          disabled={!s.loaded || long}
          onClick={(e) => click(i, e.shiftKey)}
          onWheel={(e) => wheel(i, e.deltaY)}
        >
          {label}
        </button>
      ))}
      {working && <div className="stems-progress" style={{ width: `${(mine?.progress ?? 0) * 100}%` }} />}
    </div>
  );
}

function Controls({ deck }: { deck: number }) {
  const gridEdit = useStore((s) => s.deckUi[deck].gridEdit);
  if (gridEdit) return <GridEditor deck={deck} />;
  return (
    <>
      <Pads deck={deck} />
      <Loops deck={deck} />
    </>
  );
}

/** The deck's effects. */
function DeckFx({ deck }: { deck: number }) {
  const show = useStore((s) => shows(s.look.layout, "fx", inUse.fx(s.status?.decks[deck])));
  return show ? <FxRack target={deck} /> : null;
}

export function Deck({ deck }: { deck: number }) {
  const dropTarget = useStore((s) => s.drag != null);
  // «Выступление»: a second block of pads, where the window has room for it.
  const second = useStore((s) => s.look.layout === "live" && !s.fourDecks);
  return (
    <section
      className={`deck deck-${deck % 2 === 0 ? "left" : "right"} ${dropTarget ? "drop-ready" : ""}`}
      data-deck={deck}
      style={{ "--deck": DECK_COLORS[deck] } as React.CSSProperties}
    >
      <DeckHeader deck={deck} />
      <Overview deck={deck} />
      <DeckTimes deck={deck} />
      <div className="deck-body">
        <PitchColumn deck={deck} />
        <JogWheel deck={deck} />
        {second && (
          <div className="deck-pads2">
            <Pads deck={deck} slot="padPage2" />
          </div>
        )}
        <div className="deck-controls">
          <Controls deck={deck} />
        </div>
      </div>
      <DeckFx deck={deck} />
      <Stems deck={deck} />
      <Transport deck={deck} />
    </section>
  );
}
