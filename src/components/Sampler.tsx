// The sampler panel: a bank of 8 pads beside the music browser.
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { chooseFile, emptyPadHelp, MODES, SAMPLER_PADS, samplerPadDown, samplerPadUp, TRIGGERS, triggerLabel } from "../lib/sampler";
import { useStore } from "../lib/store";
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
        <span className="sampler-title">SAMPLER</span>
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
      </div>
      <div className={`sampler-pads ${dragging && !bank.builtIn ? "dropping" : ""}`}>
        {Array.from({ length: SAMPLER_PADS }, (_, i) => (
          <SamplerPad key={`${index}-${i}`} bank={bank} index={index} pad={i} status={status} onEdit={() => setEdit(i)} />
        ))}
      </div>
      {edit != null && bank.pads[edit] && !bank.builtIn && (
        <PadEditor index={index} pad={edit} p={bank.pads[edit]!} onClose={() => setEdit(null)} />
      )}
    </section>
  );
}

function SamplerPad({
  bank,
  index,
  pad,
  status,
  onEdit,
}: {
  bank: BankView;
  index: number;
  pad: number;
  status: SamplerSnapshot | undefined;
  onEdit(): void;
}) {
  const notify = useStore((s) => s.notify);
  const p = bank.pads[pad];
  const playing = status?.playing[pad] ?? false;
  const muted = playing && !(status?.audible[pad] ?? false);
  const progress = status?.progress[pad] ?? 0;
  const cls = ["spad", p && "loaded", playing && "playing", muted && "muted", p?.missing && "missing"].filter(Boolean).join(" ");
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
      <span className="spad-name">{p ? (p.missing ? "нет файла" : p.name) : bank.builtIn ? "" : "+"}</span>
      {playing && <span className="spad-progress" style={{ width: `${Math.min(1, progress) * 100}%` }} />}
    </button>
  );
}

function BankPicker({ banks, active }: { banks: BankView[]; active: number }) {
  const notify = useStore((s) => s.notify);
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
      <button className="sampler-bank" onClick={() => setMenu(!menu)} title="Банк сэмплов" aria-haspopup="menu" aria-expanded={menu}>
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
  const change = (patch: Partial<Pick<PadView, "mode" | "trigger" | "volume">>) => {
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
