// The scratch banks: eight pads each, a file with a place to start from and
// a colour. Every change is saved at once, as in the sampler.
import { useEffect, useRef, useState } from "react";
import { ask, open as pickFile } from "@tauri-apps/plugin-dialog";
import { formatPoint, parseTime } from "../lib/format";
import { useEscape } from "../lib/hooks";
import { AUDIO_EXTENSIONS } from "../lib/sampler";
import { MAX_BANKS, NAME_MAX, PAD_NAME_MAX, pointText } from "../lib/scratch";
import { assignBankPad, saveBankPad, saveBanks, useScratch } from "../lib/scratchStore";
import { DECK_NAMES, shownDecks, trackPosition, useStore } from "../lib/store";
import type { BankPad, LoadPoint, ScratchBank, ScratchBanks } from "../lib/types";
import { HOT_CUE_COLORS } from "./waveDraw";

const TITLE = "Банки для скретча";

export function ScratchBankEditor() {
  const edit = useScratch((s) => s.bankEdit);
  const banks = useScratch((s) => s.banks);
  if (!edit || !banks?.banks.length) return null;
  return <Editor banks={banks} at={Math.min(edit.bank, banks.banks.length - 1)} pad={edit.pad ?? 0} />;
}

/** Change what a pad has; nothing if it was emptied meanwhile. */
function patchPad(bank: number, pad: number, patch: Partial<BankPad>) {
  const p = useScratch.getState().banks?.banks[bank]?.pads[pad];
  if (p) saveBankPad(bank, pad, { ...p, ...patch });
}

function Editor({ banks, at, pad }: { banks: ScratchBanks; at: number; pad: number }) {
  const list = banks.banks;
  const bank = list[at];
  const box = useRef<HTMLDivElement>(null);
  const close = () => useScratch.setState({ bankEdit: null });
  useEffect(() => box.current?.focus(), []);
  useEscape(true, box, close);

  /** The pads of the decks follow the bank being looked at. */
  const choose = (i: number, next: ScratchBank[] = list) => {
    useScratch.setState({ bankEdit: { bank: i, pad: 0 } });
    if (i !== banks.active || next !== list) saveBanks(i, next);
  };
  const add = () => {
    if (list.length >= MAX_BANKS) return useStore.getState().notify(`Больше ${MAX_BANKS} банков не сохранить`);
    let n = list.length + 1;
    while (list.some((b) => b.name === `Банк ${n}`)) n++;
    choose(list.length, [...list, { name: `Банк ${n}`, pads: Array(8).fill(null) }]);
  };
  const remove = async () => {
    if (bank.pads.some(Boolean) && !(await ask(`Удалить банк «${bank.name}»?`, { title: TITLE, kind: "warning" }))) return;
    // As it is after the question.
    const now = useScratch.getState().banks?.banks;
    if (now && now.length > 1) choose(Math.max(0, at - 1), now.filter((_, i) => i !== at));
  };
  const rename = (name: string) => {
    const now = useScratch.getState().banks;
    if (now && name.trim()) saveBanks(now.active, now.banks.map((b, i) => (i === at ? { ...b, name: name.trim() } : b)));
  };

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && close()}>
      <div className="modal wide scratch-banks" ref={box} tabIndex={-1} role="dialog" aria-label={TITLE}>
        <header>
          <h2>{TITLE}</h2>
          <button className="icon-btn" onClick={close} title="Закрыть" aria-label="Закрыть">
            ×
          </button>
        </header>
        <div className="scr-cols">
          <aside className="scr-list">
            <div className="scr-names">
              {list.map((b, i) => (
                <button key={i} className={`scr-name ${i === at ? "on" : ""}`} onClick={() => i !== at && choose(i)} title={b.name}>
                  <span>{b.name}</span>
                  <i>{b.pads.filter(Boolean).length || ""}</i>
                </button>
              ))}
            </div>
            <div className="scr-row">
              <button className="small" onClick={add}>
                Новый банк
              </button>
              <button className="small danger" disabled={list.length < 2} onClick={() => void remove()}>
                Удалить банк
              </button>
            </div>
          </aside>
          <div className="scr-main">
            <div className="scr-row">
              <span className="scr-label">Название банка</span>
              <TextBox key={at} value={bank.name} max={NAME_MAX} label="Название банка" onDone={rename} />
            </div>
            <div className="scr-grid">
              {Array.from({ length: 8 }, (_, i) => {
                const p = bank.pads[i] ?? null;
                return (
                  <button
                    key={i}
                    className={`scr-cell ${p ? "set" : ""} ${i === pad ? "on" : ""}`}
                    style={{ "--pad": p?.color ?? "var(--dim)" } as React.CSSProperties}
                    onClick={() => useScratch.setState({ bankEdit: { bank: at, pad: i } })}
                    title={p?.path}
                  >
                    <i>{i + 1}</i>
                    <span>{p?.name ?? "—"}</span>
                    <small>{p ? pointText(p.at) : ""}</small>
                  </button>
                );
              })}
            </div>
            <PadEdit key={`${at}:${pad}`} bank={at} pad={pad} p={bank.pads[pad] ?? null} />
          </div>
        </div>
        <footer>
          <button className="small primary" onClick={close}>
            Готово
          </button>
        </footer>
      </div>
    </div>
  );
}

/** Text kept while it is typed, and given over when the field is left (also
 * by closing the window). */
function TextBox({ value, max, label, className = "", onDone }: { value: string; max: number; label: string; className?: string; onDone(text: string): void }) {
  const [text, setText] = useState<string | null>(null);
  const done = () => {
    if (text != null && text !== value) onDone(text);
  };
  const latest = useRef(done);
  latest.current = done;
  useEffect(() => () => latest.current(), []);
  return (
    <input
      className={`text-input ${className}`}
      value={text ?? value}
      maxLength={max}
      aria-label={label}
      onChange={(e) => setText(e.target.value)}
      onBlur={() => {
        done();
        setText(null);
      }}
      onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
    />
  );
}

const POINTS: { value: string; label: string; at: LoadPoint }[] = [
  { value: "start", label: "Начало", at: { kind: "start" } },
  { value: "cue", label: "Кью-точка", at: { kind: "cue" } },
  ...Array.from({ length: 8 }, (_, index) => ({ value: `hot${index}`, label: `Хот-кью ${index + 1}`, at: { kind: "hot", index } as LoadPoint })),
];

function PadEdit({ bank, pad, p }: { bank: number; pad: number; p: BankPad | null }) {
  const four = useStore((s) => s.fourDecks);
  const decks = useStore((s) => s.decks);
  const file = async () => {
    const path = await pickFile({ multiple: false, directory: false, filters: [{ name: "Аудио", extensions: AUDIO_EXTENSIONS }] });
    if (typeof path === "string") assignBankPad(bank, pad, path);
  };
  /** The deck this very file is on: its place can be taken. */
  const here = p ? shownDecks(four).find((d) => decks[d].meta?.path === p.path && !decks[d].loading) : undefined;
  const at = p?.at;
  return (
    <div className="scr-pad">
      {p && at && (
        <>
          <span className="scr-label">Название</span>
          <div className="scr-row">
            <TextBox value={p.name} max={PAD_NAME_MAX} label="Название пэда" onDone={(name) => name.trim() && patchPad(bank, pad, { name: name.trim() })} />
            <span className="scr-file" title={p.path}>
              {p.path}
            </span>
          </div>
          <span className="scr-label">Откуда</span>
          <div className="scr-row">
            <select
              aria-label="Откуда"
              value={at.kind === "hot" ? `hot${at.index}` : at.kind}
              onChange={(e) => {
                const v = e.target.value;
                patchPad(bank, pad, { at: POINTS.find((x) => x.value === v)?.at ?? { kind: "time", secs: 0 } });
              }}
            >
              {POINTS.map((x) => (
                <option key={x.value} value={x.value}>
                  {x.label}
                </option>
              ))}
              <option value="time">Время</option>
            </select>
            {at.kind === "time" && (
              <TextBox
                className="scr-time"
                value={formatPoint(at.secs)}
                max={12}
                label="Время"
                onDone={(text) => {
                  const secs = parseTime(text);
                  if (secs != null) patchPad(bank, pad, { at: { kind: "time", secs } });
                }}
              />
            )}
            <button
              className="small"
              disabled={here == null}
              onClick={() => here != null && patchPad(bank, pad, { at: { kind: "time", secs: Math.round(trackPosition(here) * 1000) / 1000 } })}
              title={here == null ? "Загрузите этот файл на деку и поставьте её на нужное место" : `Где сейчас дека ${DECK_NAMES[here]}`}
            >
              Место с деки
            </button>
          </div>
          <span className="scr-label">Цвет</span>
          <div className="swatches">
            <button className={`swatch none ${p.color ? "" : "on"}`} title="Цвет деки" aria-label="Цвет деки" onClick={() => patchPad(bank, pad, { color: null })} />
            {HOT_CUE_COLORS.map((c) => (
              <button key={c} className={`swatch ${p.color === c ? "on" : ""}`} style={{ background: c }} aria-label={c} onClick={() => patchPad(bank, pad, { color: c })} />
            ))}
          </div>
        </>
      )}
      <span className="scr-label">Пэд {pad + 1}</span>
      <div className="scr-row">
        <button className="small" onClick={() => void file()}>
          Файл…
        </button>
        {shownDecks(four).map((d) => {
          const path = decks[d].meta?.path;
          return (
            <button key={d} className="small" disabled={!path || decks[d].loading} onClick={() => path && assignBankPad(bank, pad, path)} title={decks[d].meta?.title}>
              С деки {DECK_NAMES[d]}
            </button>
          );
        })}
        <span className="scr-gap" />
        {p && (
          <button className="small danger" onClick={() => saveBankPad(bank, pad, null)}>
            Убрать
          </button>
        )}
      </div>
    </div>
  );
}
