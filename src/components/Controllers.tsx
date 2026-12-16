import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/api";
import { useStore } from "../lib/store";
import type { MidiIncoming, MidiKind, MidiMap, MidiMode } from "../lib/types";
import { ScriptDocs, ScriptField } from "./ScriptField";

const MODES: { id: MidiMode; label: string; help: string }[] = [
  { id: "button", label: "Кнопка", help: "Нажата — нота или значение больше 0, отпущена — note off или 0" },
  { id: "fader", label: "Фейдер / ручка", help: "Значение 0…127 (pitch bend — 0…16383) задаёт уровень; 64 — ровно середина" },
  { id: "twos", label: "Энкодер 1 / 127", help: "Бесконечная ручка: 1, 2… — вперёд, 127, 126… — назад" },
  { id: "offset", label: "Энкодер 65 / 63", help: "Бесконечная ручка: 65, 66… — вперёд, 63, 62… — назад" },
  { id: "sign", label: "Энкодер 1 / 65", help: "Бесконечная ручка: 1, 2… — вперёд, 65, 66… — назад" },
];

const PLACEHOLDER: Record<MidiMode, string> = {
  button: "play",
  fader: "volume",
  twos: "browse",
  offset: "jog",
  sign: "browse",
};

interface Row {
  id: number;
  map: MidiMap;
  valid: boolean;
}

let nextId = 1;
const row = (map: MidiMap): Row => ({ id: nextId++, map, valid: false });

export function describeMessage(m: { kind: MidiKind; channel: number; number: number }) {
  const what = m.kind === "note" ? `Нота ${m.number}` : m.kind === "cc" ? `CC ${m.number}` : "Pitch bend";
  return `${what} · кан. ${m.channel + 1}`;
}

/** A learned message becomes a row (or rebinds one). */
function fromMessage(msg: MidiIncoming, base?: MidiMap): MidiMap {
  const mode: MidiMode = msg.kind === "note" ? "button" : base && base.mode !== "button" ? base.mode : "fader";
  return {
    device: msg.device,
    kind: msg.kind,
    channel: msg.channel,
    number: msg.kind === "pitch" ? 0 : msg.number,
    mode,
    deck: base?.deck ?? 0,
    script: base?.script ?? "",
    label: base?.label ?? "",
    takeover: base?.takeover ?? true,
    led: base?.led ?? msg.kind === "note",
  };
}

export function Controllers() {
  const open = useStore((s) => s.midiOpen);
  if (!open) return null;
  return <ControllersModal />;
}

function ControllersModal() {
  const devices = useStore((s) => s.midiDevices);
  const [rows, setRows] = useState<Row[] | null>(null);
  const [saved, setSaved] = useState<string>("");
  const [learning, setLearning] = useState<"new" | number | null>(null);
  const [last, setLast] = useState<MidiIncoming | null>(null);
  const [docs, setDocs] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const learnRef = useRef(learning);
  learnRef.current = learning;
  const listEnd = useRef<HTMLDivElement>(null);

  const close = () => useStore.setState({ midiOpen: false });

  useEffect(() => {
    api.midiMapsGet().then((maps) => {
      setRows(maps.map(row));
      setSaved(JSON.stringify(maps));
    }, console.warn);
    api.midiWatch(true).catch(console.warn);
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    listen<MidiIncoming>("midi-in", (e) => {
      const msg = e.payload;
      setLast(msg);
      const l = learnRef.current;
      if (l === null) return;
      // A note off or a fader back at 0 is not what was meant.
      if (msg.kind === "note" && !msg.down) return;
      learnRef.current = null;
      setLearning(null);
      api.midiLearn(false).catch(console.warn);
      setRows((rs) => {
        if (!rs) return rs;
        if (l === "new") return [...rs, row(fromMessage(msg))];
        return rs.map((r) => (r.id === l ? { ...r, map: fromMessage(msg, r.map) } : r));
      });
      if (l === "new") window.setTimeout(() => listEnd.current?.scrollIntoView({ block: "end" }), 50);
    }).then((u) => {
      if (cancelled) u();
      else unlisten = u;
    }, console.warn);
    return () => {
      cancelled = true;
      unlisten?.();
      api.midiWatch(false).catch(console.warn);
      api.midiLearn(false).catch(console.warn);
    };
  }, []);

  const learn = (what: "new" | number | null) => {
    setLearning(what);
    api.midiLearn(what !== null).catch(console.warn);
  };
  const update = (id: number, patch: Partial<MidiMap>) => setRows((rs) => rs && rs.map((r) => (r.id === id ? { ...r, map: { ...r.map, ...patch } } : r)));
  const setValid = (id: number, valid: boolean) => setRows((rs) => rs && rs.map((r) => (r.id === id && r.valid !== valid ? { ...r, valid } : r)));
  const remove = (id: number) => setRows((rs) => rs && rs.filter((r) => r.id !== id));
  const add = () => {
    const device = devices.length === 1 ? devices[0].name : "";
    setRows((rs) => [...(rs ?? []), row({ device, kind: "note", channel: 0, number: 0, mode: "button", deck: 0, script: "", label: "", takeover: true, led: true })]);
    window.setTimeout(() => listEnd.current?.scrollIntoView({ block: "end" }), 50);
  };

  const maps = rows?.map((r) => ({ ...r.map, script: r.map.script.trim(), label: r.map.label.trim() })) ?? [];
  const dirty = rows !== null && JSON.stringify(maps) !== saved;
  const ok = rows !== null && rows.every((r) => r.valid && r.map.script.trim());
  const save = async () => {
    setError(null);
    try {
      await api.midiMapsSet(maps);
      setSaved(JSON.stringify(maps));
    } catch (e) {
      setError(String(e));
    }
  };

  // Devices in the mapping that are not plugged in now.
  const known = new Set(devices.map((d) => d.name));
  const absent = [...new Set((rows ?? []).map((r) => r.map.device).filter((d) => d && !known.has(d)))];

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && !dirty && close()}>
      <div className="modal wide controllers">
        <header>
          <h2>Контроллеры MIDI</h2>
          <button className="icon-btn" onClick={close}>
            ×
          </button>
        </header>
        <div className="midi-devices">
          {devices.length ? (
            devices.map((d) => (
              <span key={d.name} className="midi-device" title={d.output ? "Подключено, подсветка работает" : "Подключено, без обратной связи (подсветки)"}>
                <i className="dot on" />
                {d.name}
                {d.output && <small>свет</small>}
              </span>
            ))
          ) : (
            <span className="hint">Нет подключённых MIDI-устройств. Подключите контроллер — он появится здесь сам.</span>
          )}
          {absent.map((d) => (
            <span key={d} className="midi-device off" title="Есть в маппинге, но сейчас не подключено">
              <i className="dot" />
              {d}
            </span>
          ))}
        </div>
        <div className="midi-toolbar">
          <button className={`small primary ${learning === "new" ? "learning" : ""}`} onClick={() => learn(learning === "new" ? null : "new")}>
            {learning === "new" ? "Нажмите кнопку или двиньте ручку… (отмена)" : "+ Выучить"}
          </button>
          <button className="small" onClick={add}>
            + Строка
          </button>
          <span className="midi-monitor" title="Последнее сообщение с контроллера">
            {last ? `${last.device}: ${describeMessage(last)} = ${last.value}${last.kind === "note" && !last.down ? " (отпущена)" : ""}` : "Сообщений пока нет"}
          </span>
        </div>
        <div className="midi-rows">
          {rows === null ? null : rows.length === 0 ? (
            <p className="hint">
              Маппинга пока нет. Нажмите «Выучить» и троньте кнопку, фейдер или ручку на контроллере — появится строка, останется написать, что она делает
              (например, <code>play</code> или <code>volume</code>).
            </p>
          ) : (
            rows.map((r) => (
              <MapRow
                key={r.id}
                r={r}
                devices={[...devices.map((d) => d.name), ...absent]}
                learning={learning === r.id}
                onLearn={() => learn(learning === r.id ? null : r.id)}
                onChange={(p) => update(r.id, p)}
                onValid={(v) => setValid(r.id, v)}
                onRemove={() => remove(r.id)}
              />
            ))
          )}
          <div ref={listEnd} />
        </div>
        <button className="link" onClick={() => setDocs(!docs)}>
          {docs ? "Скрыть справку" : "Справка: все действия и условия"}
        </button>
        {docs && <ScriptDocs />}
        {error && <p className="error">{error}</p>}
        <footer>
          <span className="hint">Без числа фейдер задаёт уровень сам (volume, eq_low, crossfader, tempo); энкодер — шагами (browse, jog, loop_size).</span>
          <button className="small" onClick={close}>
            {dirty ? "Отмена" : "Закрыть"}
          </button>
          <button className="small primary" onClick={save} disabled={!dirty || !ok}>
            Сохранить
          </button>
        </footer>
      </div>
    </div>
  );
}

function MapRow({
  r,
  devices,
  learning,
  onLearn,
  onChange,
  onValid,
  onRemove,
}: {
  r: Row;
  devices: string[];
  learning: boolean;
  onLearn(): void;
  onChange(p: Partial<MidiMap>): void;
  onValid(v: boolean): void;
  onRemove(): void;
}) {
  const m = r.map;
  const names = m.device && !devices.includes(m.device) ? [...devices, m.device] : devices;
  const num = (v: string, max: number) => Math.max(0, Math.min(max, Math.round(Number(v) || 0)));
  return (
    <div className={`midi-row ${learning ? "learning" : ""}`}>
      <div className="midi-row-head">
        <select value={m.device} onChange={(e) => onChange({ device: e.target.value })} title="Устройство">
          <option value="">Любое устройство</option>
          {names.map((n) => (
            <option key={n} value={n}>
              {n}
            </option>
          ))}
        </select>
        <select value={m.kind} onChange={(e) => onChange({ kind: e.target.value as MidiKind })} title="Тип сообщения">
          <option value="note">Нота</option>
          <option value="cc">CC</option>
          <option value="pitch">Pitch bend</option>
        </select>
        {m.kind !== "pitch" && (
          <input className="text-input num" type="number" min={0} max={127} value={m.number} onChange={(e) => onChange({ number: num(e.target.value, 127) })} title="Номер ноты или контроллера" />
        )}
        <label className="midi-ch" title="MIDI-канал">
          кан.
          <input className="text-input num" type="number" min={1} max={16} value={m.channel + 1} onChange={(e) => onChange({ channel: num(e.target.value, 16) - 1 })} />
        </label>
        <button className={`small learn ${learning ? "on" : ""}`} onClick={onLearn} title="Выучить: нажать кнопку или двинуть ручку на контроллере">
          {learning ? "Жду…" : "Выучить"}
        </button>
        <select value={m.mode} onChange={(e) => onChange({ mode: e.target.value as MidiMode })} title={MODES.find((x) => x.id === m.mode)?.help}>
          {MODES.map((x) => (
            <option key={x.id} value={x.id} title={x.help}>
              {x.label}
            </option>
          ))}
        </select>
        <select value={m.deck ?? ""} onChange={(e) => onChange({ deck: e.target.value === "" ? null : Number(e.target.value) })} title="Для какой деки скрипт">
          <option value={0}>Дека A</option>
          <option value={1}>Дека B</option>
          <option value="">Общая</option>
        </select>
        <input className="text-input label" value={m.label} maxLength={60} placeholder="Название" onChange={(e) => onChange({ label: e.target.value })} />
        {m.mode === "fader" ? (
          <label className="check" title="Фейдер не прыгает: начинает управлять, когда дойдёт до текущего значения">
            <input type="checkbox" checked={m.takeover} onChange={(e) => onChange({ takeover: e.target.checked })} />
            перехват
          </label>
        ) : (
          <label className="check" title="Подсвечивать кнопку на контроллере по состоянию (play — горит, пока играет)">
            <input type="checkbox" checked={m.led} disabled={m.kind === "pitch"} onChange={(e) => onChange({ led: e.target.checked })} />
            свет
          </label>
        )}
        <button className="icon-btn small-x" onClick={onRemove} title="Удалить строку">
          ×
        </button>
      </div>
      <ScriptField value={m.script} onChange={(script) => onChange({ script })} onValid={onValid} placeholder={PLACEHOLDER[m.mode]} />
    </div>
  );
}
