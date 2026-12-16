// The sampler panel: a bank of 8 pads beside the music browser.
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import {
  chooseFile,
  emptyPadHelp,
  LIVE_SOURCES,
  MODES,
  REC_BEATS,
  SAMPLER_PADS,
  samplerPadDown,
  samplerPadUp,
  TRIGGERS,
  triggerLabel,
} from "../lib/sampler";
import { DECK_NAMES, useStore } from "../lib/store";
import type { BankView, PadView, SamplerSnapshot } from "../lib/types";
import { Knob } from "./Knob";

const SAMPLER_COLOR = "#b48cff";

/** Close a popup on any pointer press outside `box`. */
function useOutside(open: boolean, box: React.RefObject<HTMLElement | null>, close: () => void) {
  useEffect(() => {
    if (!open) return;
    const down = (e: PointerEvent) => {
      if (!box.current?.contains(e.target as Node)) close();
    };
    window.addEventListener("pointerdown", down);
    return () => window.removeEventListener("pointerdown", down);
  }, [open, box, close]);
}

export function Sampler() {
  const sampler = useStore((s) => s.sampler);
  const status = useStore((s) => s.status?.sampler);
  const ui = useStore((s) => s.samplerUi);
  const setSamplerUi = useStore((s) => s.setSamplerUi);
  const dragging = useStore((s) => s.drag != null);
  const [edit, setEdit] = useState<number | null>(null);

  if (!sampler) return <section className="sampler" aria-label="Сэмплер" />;
  const index = sampler.active;
  const bank = sampler.banks[index];

  return (
    <section className="sampler" aria-label="Сэмплер">
      <div className="sampler-head">
        <span className="sampler-title">
          SAMPLER
          {sampler.route != null && (
            <span className="sampler-route" title={`Сэмплер играет через деку ${DECK_NAMES[sampler.route]}`}>
              →{DECK_NAMES[sampler.route]}
            </span>
          )}
        </span>
        <BankPicker banks={sampler.banks} active={index} />
        <Knob
          value={ui.volume}
          min={0}
          max={1}
          defaultValue={0.8}
          onChange={(v) => setSamplerUi({ volume: v })}
          label=""
          color={SAMPLER_COLOR}
          size={24}
          title={`Громкость сэмплера: ${Math.round(ui.volume * 100)}%`}
        />
        <button className={`pfl sampler-cue ${ui.pfl ? "on" : ""}`} onClick={() => setSamplerUi({ pfl: !ui.pfl })} title="Сэмплер в наушники">
          CUE
        </button>
        <button className="sampler-stop" onClick={() => api.sampler({ type: "stopAll" })} title="Остановить все сэмплы" aria-label="Остановить все сэмплы">
          ■
        </button>
        <SamplerMenu route={sampler.route} builtIn={bank.builtIn} />
      </div>
      <div className={`sampler-pads ${dragging && !bank.builtIn ? "dropping" : ""} ${ui.arm && !bank.builtIn ? "armed" : ""}`}>
        {Array.from({ length: SAMPLER_PADS }, (_, i) => (
          <SamplerPad
            key={`${index}-${i}`}
            bank={bank}
            index={index}
            pad={i}
            status={status}
            recording={sampler.recording?.bank === index && sampler.recording.pad === i}
            onEdit={() => setEdit(i)}
          />
        ))}
      </div>
      {edit != null && bank.pads[edit] && !bank.builtIn && (
        <PadEditor index={index} pad={edit} p={bank.pads[edit]!} onClose={() => setEdit(null)} />
      )}
    </section>
  );
}

/** Where the sampler plays, and recording from the master or the mic. */
function SamplerMenu({ route, builtIn }: { route: number | null; builtIn: boolean }) {
  const notify = useStore((s) => s.notify);
  const ui = useStore((s) => s.samplerUi);
  const setSamplerUi = useStore((s) => s.setSamplerUi);
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useOutside(open, box, () => setOpen(false));
  useEffect(() => {
    if (!ui.arm) return;
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setSamplerUi({ arm: null });
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [ui.arm, setSamplerUi]);
  return (
    <div className="sampler-more" ref={box}>
      <button
        className={`sampler-stop sampler-rec ${ui.arm ? "armed" : ""}`}
        onClick={() => (ui.arm ? setSamplerUi({ arm: null }) : setOpen(!open))}
        title={ui.arm ? "Отменить запись (Esc)" : "Запись на пэд и выход сэмплера"}
        aria-haspopup="menu"
        aria-expanded={open}
      >
        ●
      </button>
      {open && (
        <div className="sampler-menu sampler-more-menu" role="menu">
          <span className="sampler-menu-label">ЗАПИСАТЬ НА ПЭД</span>
          <div className="sampler-seg">
            {REC_BEATS.map((b) => (
              <button key={b} className={ui.recBeats === b ? "on" : ""} onClick={() => setSamplerUi({ recBeats: b })} title={`${b} ${b === 1 ? "доля" : b < 5 ? "доли" : "долей"}`}>
                {b}
              </button>
            ))}
          </div>
          {LIVE_SOURCES.map((s) => (
            <button
              key={s.id}
              role="menuitem"
              title={s.help}
              onClick={() => {
                setOpen(false);
                if (builtIn) return notify("Встроенный банк не меняется — выберите или создайте свой банк");
                setSamplerUi({ arm: s.id });
                notify(`Нажмите пэд — запись ${s.id === "master" ? "с мастера" : "с микрофона"}, ${ui.recBeats} дол. (Esc — отмена)`);
              }}
            >
              ● {s.label}
            </button>
          ))}
          <hr />
          <span className="sampler-menu-label">ВЫХОД</span>
          <div className="sampler-seg">
            <button
              className={route == null ? "on" : ""}
              onClick={() => api.samplerRoute(null).catch((e) => notify(String(e)))}
              title="Сразу в мастер, мимо кроссфейдера"
            >
              МАСТЕР
            </button>
            {DECK_NAMES.map((n, d) => (
              <button
                key={n}
                className={route === d ? "on" : ""}
                onClick={() => api.samplerRoute(d).catch((e) => notify(String(e)))}
                title={`Через канал деки ${n}: её эквалайзер, фильтр, эффекты, фейдер и кроссфейдер`}
              >
                {n}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

function SamplerPad({
  bank,
  index,
  pad,
  status,
  recording,
  onEdit,
}: {
  bank: BankView;
  index: number;
  pad: number;
  status: SamplerSnapshot | undefined;
  recording: boolean;
  onEdit(): void;
}) {
  const notify = useStore((s) => s.notify);
  const p = bank.pads[pad];
  const playing = status?.playing[pad] ?? false;
  const muted = playing && !(status?.audible[pad] ?? false);
  const progress = status?.progress[pad] ?? 0;
  const cls = ["spad", p && "loaded", playing && "playing", muted && "muted", p?.missing && "missing", recording && "recording"]
    .filter(Boolean)
    .join(" ");
  const help = p
    ? `${p.name}\n${MODES.find((m) => m.id === p.mode)?.label} · ${triggerLabel(p.trigger)}${p.missing ? "\nФайл не найден" : ""}\nShift — стоп${bank.builtIn ? "" : ", правый клик — настройки"}`
    : emptyPadHelp(bank.builtIn);
  return (
    <button
      className={cls}
      data-sampler-pad={pad}
      title={help}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        if (p) e.currentTarget.setPointerCapture(e.pointerId);
        samplerPadDown(pad, e.shiftKey);
      }}
      onPointerUp={() => p && samplerPadUp(pad)}
      onPointerCancel={() => p && samplerPadUp(pad)}
      onContextMenu={(e) => {
        e.preventDefault();
        if (bank.builtIn) notify("Встроенный банк не меняется — создайте свой банк в меню банков");
        else if (p) onEdit();
        else void chooseFile(index, pad);
      }}
    >
      <span className="spad-top">
        <span className="spad-num">{pad + 1}</span>
        {p?.mode === "loop" && <span className="spad-tag">LOOP</span>}
      </span>
      <span className="spad-name">{recording ? "запись…" : p ? (p.missing ? "нет файла" : p.name) : bank.builtIn ? "" : "+"}</span>
      {playing && <span className="spad-progress" style={{ width: `${Math.min(1, progress) * 100}%` }} />}
    </button>
  );
}

function BankPicker({ banks, active }: { banks: BankView[]; active: number }) {
  const notify = useStore((s) => s.notify);
  const decks = useStore((s) => s.decks);
  const [menu, setMenu] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const close = () => {
    setMenu(false);
    setConfirm(false);
  };
  useOutside(menu, box, close);
  const bank = banks[active];
  const run = (p: Promise<unknown>) => p.catch((e) => notify(String(e)));

  if (renaming) {
    const done = (name: string | null) => {
      setRenaming(false);
      if (name != null && name.trim() && name.trim() !== bank.name) run(api.samplerRenameBank(active, name));
    };
    return (
      <input
        className="sampler-bank sampler-rename"
        defaultValue={bank.name}
        autoFocus
        maxLength={24}
        onFocus={(e) => e.currentTarget.select()}
        onBlur={(e) => done(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") done(e.currentTarget.value);
          if (e.key === "Escape") done(null);
          e.stopPropagation();
        }}
        aria-label="Имя банка"
      />
    );
  }

  return (
    <div className="sampler-bank-box" ref={box}>
      <button
        className="sampler-bank"
        onClick={() => setMenu(!menu)}
        title={bank.track ? `Банк сэмплов трека «${bank.track}»` : "Банк сэмплов"}
        aria-haspopup="menu"
        aria-expanded={menu}
      >
        {bank.track && <span className="sampler-linked">♪ </span>}
        {bank.name} ▾
      </button>
      {menu && (
        <div className="sampler-menu" role="menu">
          {banks.map((b, i) => (
            <button
              key={i}
              role="menuitemradio"
              aria-checked={i === active}
              className={i === active ? "on" : ""}
              onClick={() => {
                close();
                if (i !== active) run(api.samplerSelectBank(i));
              }}
            >
              {b.track && <span className="sampler-linked">♪ </span>}
              {b.name}
            </button>
          ))}
          <hr />
          <button
            role="menuitem"
            onClick={() => {
              close();
              run(api.samplerAddBank());
            }}
          >
            + НОВЫЙ БАНК
          </button>
          {!bank.builtIn && (
            <>
              <button
                role="menuitem"
                onClick={() => {
                  close();
                  setRenaming(true);
                }}
              >
                ПЕРЕИМЕНОВАТЬ
              </button>
              {decks.map((d, i) =>
                d.meta ? (
                  <button
                    key={i}
                    role="menuitem"
                    title={`Банк будет включаться сам, когда «${d.meta.title || d.meta.path}» загружается на деку`}
                    onClick={() => {
                      close();
                      run(api.samplerLinkBank(active, i));
                    }}
                  >
                    ♪ ПРИВЯЗАТЬ К ТРЕКУ ДЕКИ {DECK_NAMES[i]}
                  </button>
                ) : null,
              )}
              {bank.track && (
                <button
                  role="menuitem"
                  title={`Сейчас: «${bank.track}»`}
                  onClick={() => {
                    close();
                    run(api.samplerLinkBank(active, null));
                  }}
                >
                  ОТВЯЗАТЬ ОТ ТРЕКА
                </button>
              )}
              <button
                role="menuitem"
                className="danger"
                onClick={() => {
                  if (!confirm) return setConfirm(true);
                  close();
                  run(api.samplerRemoveBank(active));
                }}
                title="Удалить банк; записанные в него сэмплы тоже удаляются"
              >
                {confirm ? "ТОЧНО УДАЛИТЬ?" : "УДАЛИТЬ БАНК"}
              </button>
            </>
          )}
        </div>
      )}
    </div>
  );
}

function PadEditor({ index, pad, p, onClose }: { index: number; pad: number; p: PadView; onClose(): void }) {
  const notify = useStore((s) => s.notify);
  const box = useRef<HTMLDivElement>(null);
  const [volume, setVolume] = useState(p.volume);
  useOutside(true, box, onClose);
  const change = (patch: Partial<Pick<PadView, "mode" | "trigger" | "volume" | "start" | "end">>) => {
    api.samplerPadSettings(index, pad, { mode: p.mode, trigger: p.trigger, volume, ...patch }).catch((e) => notify(String(e)));
  };
  return (
    <div className="pad-editor" ref={box} role="dialog" aria-label={`Пэд ${pad + 1}`}>
      <div className="pad-editor-head">
        <span title={p.name}>
          {pad + 1}. {p.name}
        </span>
        <button onClick={onClose} aria-label="Закрыть">
          ✕
        </button>
      </div>
      <div className="pad-editor-row">
        <span>РЕЖИМ</span>
        <div className="seg">
          {MODES.map((m) => (
            <button key={m.id} className={p.mode === m.id ? "on" : ""} onClick={() => change({ mode: m.id })} title={m.help}>
              {m.label}
            </button>
          ))}
        </div>
      </div>
      <div className="pad-editor-row">
        <span>ЗАПУСК</span>
        <div className="seg seg-2">
          {TRIGGERS.map((t) => (
            <button key={t.id} className={p.trigger === t.id ? "on" : ""} onClick={() => change({ trigger: t.id })} title={t.help}>
              {t.label}
            </button>
          ))}
        </div>
      </div>
      <div className="pad-editor-row">
        <span>ГРОМК.</span>
        <input
          type="range"
          min={0}
          max={1}
          step={0.01}
          value={volume}
          onChange={(e) => {
            const v = Number(e.currentTarget.value);
            setVolume(v);
            change({ volume: v });
          }}
          aria-label="Громкость пэда"
        />
        <span className="pad-editor-num">{Math.round(volume * 100)}%</span>
      </div>
      <TrimEditor index={index} pad={pad} p={p} onTrim={(start, end) => change({ start, end })} />
      <div className="pad-editor-foot">
        <button
          onClick={() => {
            onClose();
            void chooseFile(index, pad);
          }}
        >
          ДРУГОЙ ФАЙЛ…
        </button>
        <button
          className="danger"
          onClick={() => {
            onClose();
            api.samplerClear(index, pad).catch((e) => notify(String(e)));
          }}
        >
          ОЧИСТИТЬ
        </button>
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
