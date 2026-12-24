// The sampler panel: a bank of 8 pads beside the music browser.
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { inUse, shows } from "../lib/look";
import {
  chooseFile,
  emptyPadHelp,
  LIVE_SOURCES,
  MODES,
  REC_BEATS,
  SAMPLER_PADS,
  samplerPadDown,
  samplerPadUp,
  triggerLabel,
} from "../lib/sampler";
import { DECK_NAMES, useStore } from "../lib/store";
import type { BankView, SamplerSnapshot } from "../lib/types";
import { Knob } from "./Knob";
import { SampleEditor } from "./SampleEditor";

const SAMPLER_COLOR = "var(--sampler)";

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
  const recording = ui.arm != null || sampler?.recording != null;
  const shown = useStore((s) => shows(s.look.layout, "sampler", inUse.sampler(s.status?.sampler, recording, edit != null)));

  if (!shown) return null;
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
        <SampleEditor index={index} pad={edit} p={bank.pads[edit]!} onClose={() => setEdit(null)} />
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
      style={p?.color ? ({ "--sampler": p.color } as React.CSSProperties) : undefined}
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
