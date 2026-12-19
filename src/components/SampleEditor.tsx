// The sample editor: everything about one pad of the user's bank. Each
// change applies at once (the pad can be played while editing).
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { chooseFile, MODES, TRIGGERS } from "../lib/sampler";
import { decibels, followChoices, following, KEY_MATCHES, keyState, readBpm, STEMS, stemsHeard, stemsLabel, toggleStem } from "../lib/sampleEdit";
import { useStore } from "../lib/store";
import type { PadChange, PadView } from "../lib/types";
import { HOT_CUE_COLORS } from "./waveDraw";

export function SampleEditor({ index, pad, p, onClose }: { index: number; pad: number; p: PadView; onClose(): void }) {
  const notify = useStore((s) => s.notify);
  const playing = useStore((s) => s.status?.sampler.playing[pad] ?? false);
  const box = useRef<HTMLDivElement>(null);
  const [volume, setVolume] = useState(p.volume);
  const [gain, setGain] = useState(p.gainDb);
  const [name, setName] = useState(p.name);
  const [bpm, setBpm] = useState(p.bpm == null ? "" : String(p.bpm));
  const [key, setKey] = useState(p.key ?? "");
  const [finding, setFinding] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => setName(p.name), [p.name]);
  useEffect(() => setBpm(p.bpm == null ? "" : String(p.bpm)), [p.bpm]);
  useEffect(() => setKey(p.key ?? ""), [p.key]);
  useEffect(() => box.current?.focus(), []);

  const change = (c: PadChange) => {
    setError(null);
    api.samplerPadSettings(index, pad, c).catch((e) => setError(String(e)));
  };
  const commitName = () => name.trim() !== p.name && change({ name });
  const commitBpm = () => {
    const v = readBpm(bpm);
    if (v === undefined) return setError("Темп — число от 20 до 400 (или пусто)");
    if (v !== p.bpm) change({ bpm: v ?? 0 });
  };
  const commitKey = () => key.trim() !== (p.key ?? "") && change({ key: key.trim() });
  const detect = () => {
    setFinding(true);
    setError(null);
    api
      .samplerDetectKey(index, pad)
      .then((k) => notify(`Тональность сэмпла: ${k}`))
      .catch((e) => setError(String(e)))
      .finally(() => setFinding(false));
  };
  const enter = (e: React.KeyboardEvent<HTMLInputElement>) => e.key === "Enter" && e.currentTarget.blur();
  // Closing keeps what was typed and not yet applied (if it can be).
  const close = () => {
    const c: PadChange = {};
    if (name.trim() && name.trim() !== p.name) c.name = name;
    const v = readBpm(bpm);
    if (v !== undefined && v !== p.bpm) c.bpm = v ?? 0;
    if (key.trim() !== (p.key ?? "")) c.key = key.trim();
    if (Object.keys(c).length) api.samplerPadSettings(index, pad, c).catch((e) => notify(String(e)));
    onClose();
  };

  const follow = following(p.mode, p.follow, p.bpm);
  const heard = stemsHeard(p.stems);
  const state = keyState(p);

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && close()}>
      <div
        className="modal wide sample-editor"
        style={p.color ? ({ "--sampler": p.color } as React.CSSProperties) : undefined}
        ref={box}
        tabIndex={-1}
        role="dialog"
        aria-label={`Сэмпл на пэде ${pad + 1}`}
        onKeyDown={(e) => e.key === "Escape" && close()}
      >
        <header>
          <h2>
            Сэмпл <span className="se-pad">пэд {pad + 1}</span>
          </h2>
          <button className="icon-btn" onClick={close} title="Закрыть">
            ×
          </button>
        </header>

        <div className="se-name">
          <input
            className="text-input"
            value={name}
            maxLength={24}
            aria-label="Имя сэмпла"
            onChange={(e) => setName(e.target.value)}
            onBlur={commitName}
            onKeyDown={enter}
          />
          <div className="swatches small" role="radiogroup" aria-label="Цвет пэда">
            <button className={`swatch se-own ${p.color ? "" : "on"}`} title="Цвет сэмплера" aria-label="Цвет сэмплера" onClick={() => change({ color: "" })} />
            {HOT_CUE_COLORS.map((c) => (
              <button key={c} className={`swatch ${p.color === c ? "on" : ""}`} style={{ background: c }} aria-label={c} onClick={() => change({ color: c })} />
            ))}
          </div>
        </div>

        <div className="se-trim">
          <TrimEditor index={index} pad={pad} p={p} onTrim={(start, end) => change({ start, end })} />
          <button
            className={`small se-listen ${playing ? "on" : ""}`}
            onPointerDown={(e) => {
              e.currentTarget.setPointerCapture(e.pointerId);
              api.sampler({ type: "padDown", value: pad });
            }}
            onPointerUp={() => api.sampler({ type: "padUp", value: pad })}
            title="Сыграть пэд (как нажатие на него)"
          >
            {playing ? "■ Играет" : "▶ Слушать"}
          </button>
        </div>

        <div className="se-grid">
          <span className="se-label">Режим</span>
          <div className="cl-seg compact">
            {MODES.map((m) => (
              <button key={m.id} className={p.mode === m.id ? "on" : ""} style={{ "--c": "var(--sampler)" } as React.CSSProperties} onClick={() => change({ mode: m.id })} title={m.help}>
                {m.id === "drop" ? "Один раз" : "Петлёй"}
              </button>
            ))}
          </div>

          <span className="se-label">Скорость</span>
          <div className="cl-seg compact">
            {followChoices(p.mode, p.bpm).map((f) => (
              <button
                key={f.id}
                className={follow === f.id ? "on" : ""}
                disabled={f.off != null}
                style={{ "--c": "var(--sampler)" } as React.CSSProperties}
                onClick={() => change({ follow: f.id })}
                title={f.off ?? f.help}
              >
                {f.label}
              </button>
            ))}
          </div>

          <span className="se-label">Запуск</span>
          <div className="cl-seg compact">
            {TRIGGERS.map((t) => (
              <button key={t.id} className={p.trigger === t.id ? "on" : ""} style={{ "--c": "var(--sampler)" } as React.CSSProperties} onClick={() => change({ trigger: t.id })} title={t.help}>
                {t.label}
              </button>
            ))}
          </div>

          <span className="se-label">Темп</span>
          <div className="se-row">
            <input
              className="text-input se-num"
              value={bpm}
              placeholder="—"
              inputMode="decimal"
              aria-label="Темп сэмпла, BPM"
              onChange={(e) => setBpm(e.target.value)}
              onBlur={commitBpm}
              onKeyDown={enter}
            />
            <span className="se-unit">BPM</span>
            <button className="small" disabled={p.bpm == null || p.bpm / 2 < 20} onClick={() => p.bpm && change({ bpm: p.bpm / 2 })} title="Вдвое медленнее">
              ÷2
            </button>
            <button className="small" disabled={p.bpm == null || p.bpm * 2 > 400} onClick={() => p.bpm && change({ bpm: p.bpm * 2 })} title="Вдвое быстрее">
              ×2
            </button>
            <small className="se-hint">Для петли: по нему она встаёт в доли деки</small>
          </div>

          <span className="se-label">Громкость</span>
          <div className="se-row">
            <input
              type="range"
              min={0}
              max={1}
              step={0.01}
              value={volume}
              aria-label="Громкость пэда"
              onChange={(e) => {
                const v = Number(e.currentTarget.value);
                setVolume(v);
                change({ volume: v });
              }}
            />
            <span className="se-value">{Math.round(volume * 100)}%</span>
            <span className="se-label inline">Усиление</span>
            <input
              type="range"
              min={-24}
              max={12}
              step={0.5}
              value={gain}
              aria-label="Усиление сэмпла, дБ"
              onChange={(e) => {
                const v = Number(e.currentTarget.value);
                setGain(v);
                change({ gainDb: v });
              }}
              onDoubleClick={() => {
                setGain(0);
                change({ gainDb: 0 });
              }}
              title="Двойной щелчок — 0 дБ"
            />
            <span className="se-value">{decibels(gain)}</span>
          </div>

          <span className="se-label">Стемы</span>
          <div className="se-row">
            <div className="cl-seg compact">
              <button className={heard === 31 ? "on" : ""} style={{ "--c": "var(--sampler)" } as React.CSSProperties} onClick={() => change({ stems: 0 })}>
                Весь
              </button>
              {STEMS.map((s) => (
                <button
                  key={s.bit}
                  className={heard !== 31 && heard & s.bit ? "on" : ""}
                  style={{ "--c": "var(--sampler)" } as React.CSSProperties}
                  onClick={() => change({ stems: toggleStem(p.stems, s.bit) })}
                  aria-pressed={heard !== 31 && (heard & s.bit) !== 0}
                >
                  {s.label}
                </button>
              ))}
            </div>
            <small className="se-hint">Слышно: {stemsLabel(p.stems)}</small>
          </div>

          <span className="se-label">Тональность</span>
          <div className="se-row">
            <input
              className="text-input se-num"
              value={key}
              placeholder="?"
              aria-label="Тональность сэмпла"
              onChange={(e) => setKey(e.target.value)}
              onBlur={commitKey}
              onKeyDown={enter}
            />
            <button className="small" onClick={detect} disabled={finding}>
              {finding ? "Слушаю…" : "Определить"}
            </button>
            <div className="cl-seg compact">
              {KEY_MATCHES.map((k) => (
                <button key={k.id} className={p.keyMatch === k.id ? "on" : ""} style={{ "--c": "var(--sampler)" } as React.CSSProperties} onClick={() => change({ keyMatch: k.id })} title={k.help}>
                  {k.label}
                </button>
              ))}
            </div>
          </div>
          {state && (
            <>
              <span />
              <small className="se-hint">{state}</small>
            </>
          )}
        </div>

        {error && <p className="error">{error}</p>}
        <footer>
          <button
            className="small"
            onClick={() => {
              onClose();
              void chooseFile(index, pad);
            }}
          >
            Другой файл…
          </button>
          <button
            className="small danger"
            onClick={() => {
              onClose();
              api.samplerClear(index, pad).catch((e) => notify(String(e)));
            }}
          >
            Очистить пэд
          </button>
          <span className="spacer" />
          <button className="small primary" onClick={close}>
            Готово
          </button>
        </footer>
      </div>
    </div>
  );
}

const TRIM_POINTS = 240;

/** The sample's waveform with two handles: the part between them plays. */
function TrimEditor({ index, pad, p, onTrim }: { index: number; pad: number; p: PadView; onTrim(start: number, end: number): void }) {
  const [peaks, setPeaks] = useState<number[] | null>(null);
  const [range, setRange] = useState<[number, number]>([p.start, p.end]);
  const drag = useRef<0 | 1 | null>(null);
  const area = useRef<HTMLDivElement>(null);
  useEffect(() => setRange([p.start, p.end]), [p.start, p.end]);
  useEffect(() => {
    let live = true;
    api.samplerPeaks(index, pad, TRIM_POINTS).then(
      (v) => live && setPeaks(v),
      () => live && setPeaks([]),
    );
    return () => {
      live = false;
    };
  }, [index, pad, p.name]);

  const at = (e: React.PointerEvent) => {
    const r = area.current!.getBoundingClientRect();
    return Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
  };
  const move = (e: React.PointerEvent) => {
    if (drag.current == null) return;
    const x = at(e);
    const MIN = 0.01;
    setRange(([a, b]) => (drag.current === 0 ? [Math.min(x, b - MIN), b] : [a, Math.max(x, a + MIN)]));
  };
  const done = () => {
    if (drag.current == null) return;
    drag.current = null;
    if (range[0] !== p.start || range[1] !== p.end) onTrim(range[0], range[1]);
  };
  const [a, b] = range;
  const max = Math.max(1e-3, ...(peaks ?? []));
  return (
    <div className="pad-editor-row pad-trim-row">
      <span>ОБРЕЗКА</span>
      <div
        className="pad-trim"
        ref={area}
        onPointerDown={(e) => {
          const x = at(e);
          drag.current = Math.abs(x - a) <= Math.abs(x - b) ? 0 : 1;
          e.currentTarget.setPointerCapture(e.pointerId);
          move(e);
        }}
        onPointerMove={move}
        onPointerUp={done}
        onPointerCancel={done}
        onDoubleClick={() => {
          setRange([0, 1]);
          onTrim(0, 1);
        }}
        title="Тяните края: играет только кусок между ними. Двойной клик — весь сэмпл"
        role="group"
        aria-label="Обрезка сэмпла"
      >
        {peaks?.length ? (
          <svg viewBox={`0 0 ${peaks.length} 2`} preserveAspectRatio="none" aria-hidden="true">
            <path d={peaks.map((v, i) => `M${i + 0.5} ${1 - v / max} V${1 + v / max}`).join("")} />
          </svg>
        ) : (
          <span className="pad-trim-empty">{peaks ? "нет волны" : "…"}</span>
        )}
        <div className="pad-trim-out" style={{ left: 0, width: `${a * 100}%` }} />
        <div className="pad-trim-out" style={{ left: `${b * 100}%`, right: 0 }} />
        <div className="pad-trim-handle" style={{ left: `${a * 100}%` }} />
        <div className="pad-trim-handle" style={{ left: `${b * 100}%` }} />
      </div>
      <span className="pad-editor-num">{Math.round((b - a) * 100)}%</span>
    </div>
  );
}
