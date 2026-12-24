import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { save as saveFile } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { describeMessage, isJog, learnKind, PAIR_WAIT, TURN_MAX, TURN_MIN, turnSteps, withTurn } from "../lib/controllersInfo";
import { DECK_NAMES, refreshReady, useStore } from "../lib/store";
import { renderSVG } from "uqr";
import type { MidiIncoming, MidiKind, MidiMap, MidiMode, ReadyMapping, RemoteView, SyncSettings, SyncView } from "../lib/types";
import { HidTab } from "./HidTab";
import { MappingFiles, MIDI_MODES, ReadyLine, ReadySection, stepsText } from "./ReadyMappings";
import { ScriptDocs, ScriptField } from "./ScriptField";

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

/** A learned message becomes a row (or rebinds one). */
function fromMessage(msg: MidiIncoming, base?: MidiMap): MidiMap {
  const mode: MidiMode = msg.kind === "note" ? "button" : msg.kind === "cc14" ? "fader" : base && base.mode !== "button" ? base.mode : "fader";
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
    ...(base?.light && { light: base.light }),
  };
}

export function Controllers() {
  const open = useStore((s) => s.midiOpen);
  if (!open) return null;
  return <ControllersModal />;
}

function ControllersModal() {
  const [tab, setTab] = useState<"map" | "hid" | "sync" | "remote">("map");
  const [dirty, setDirty] = useState({ map: false, hid: false, sync: false });
  const close = () => useStore.setState({ midiOpen: false });
  const markMap = useCallback((d: boolean) => setDirty((x) => (x.map === d ? x : { ...x, map: d })), []);
  const markHid = useCallback((d: boolean) => setDirty((x) => (x.hid === d ? x : { ...x, hid: d })), []);
  const markSync = useCallback((d: boolean) => setDirty((x) => (x.sync === d ? x : { ...x, sync: d })), []);
  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && !dirty.map && !dirty.hid && !dirty.sync && close()}>
      <div className="modal wide controllers">
        <header>
          <div className="modal-tabs" role="tablist">
            <button role="tab" aria-selected={tab === "map"} className={tab === "map" ? "on" : ""} onClick={() => setTab("map")}>
              Контроллеры MIDI{dirty.map ? " •" : ""}
            </button>
            <button role="tab" aria-selected={tab === "hid"} className={tab === "hid" ? "on" : ""} onClick={() => setTab("hid")}>
              HID{dirty.hid ? " •" : ""}
            </button>
            <button role="tab" aria-selected={tab === "sync"} className={tab === "sync" ? "on" : ""} onClick={() => setTab("sync")}>
              MIDI Clock и OSC{dirty.sync ? " •" : ""}
            </button>
            <button role="tab" aria-selected={tab === "remote"} className={tab === "remote" ? "on" : ""} onClick={() => setTab("remote")}>
              Пульт с телефона
            </button>
          </div>
          <button className="icon-btn" onClick={close}>
            ×
          </button>
        </header>
        {/* All stay mounted, so switching keeps unsaved edits. */}
        <div className="modal-tab" hidden={tab !== "map"}>
          <MappingTab onClose={close} onDirty={markMap} />
        </div>
        <div className="modal-tab" hidden={tab !== "hid"}>
          <HidTab onClose={close} onDirty={markHid} active={tab === "hid"} />
        </div>
        <div className="modal-tab" hidden={tab !== "sync"}>
          <SyncTab onClose={close} onDirty={markSync} active={tab === "sync"} />
        </div>
        <div className="modal-tab" hidden={tab !== "remote"}>
          <RemoteTab onClose={close} active={tab === "remote"} />
        </div>
      </div>
    </div>
  );
}

function MappingTab({ onClose: close, onDirty }: { onClose(): void; onDirty(d: boolean): void }) {
  const devices = useStore((s) => s.midiDevices);
  const [rows, setRows] = useState<Row[] | null>(null);
  const [saved, setSaved] = useState<string>("");
  const all = useStore((s) => s.readyMappings);
  const ready = useMemo(() => all.filter((m) => m.kind === "midi"), [all]);
  const [readyOpen, setReadyOpen] = useState(false);
  const [learning, setLearning] = useState<"new" | number | null>(null);
  /** The jog being measured: of a ready mapping, or of an own row. */
  const [turning, setTurning] = useState<Turning | null>(null);
  const [last, setLast] = useState<MidiIncoming | null>(null);
  const [docs, setDocs] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const learnRef = useRef(learning);
  learnRef.current = learning;
  /** Messages since «Выучить» or «Замерить оборот» (null: neither). */
  const seen = useRef<MidiIncoming[] | null>(null);
  const listEnd = useRef<HTMLDivElement>(null);

  useEffect(() => {
    api.midiMapsGet().then((maps) => {
      setRows(maps.map(row));
      setSaved(JSON.stringify(maps));
    }, console.warn);
    api.midiWatch(true).catch(console.warn);
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    let wait = 0;
    const learned = (msg: MidiIncoming | null) => {
      const l = learnRef.current;
      if (l === null || !msg) return;
      learnRef.current = null;
      seen.current = null;
      setLearning(null);
      api.midiLearn(false).catch(console.warn);
      setRows((rs) => {
        if (!rs) return rs;
        if (l === "new") return [...rs, row(fromMessage(msg))];
        return rs.map((r) => (r.id === l ? { ...r, map: fromMessage(msg, r.map) } : r));
      });
      if (l === "new") window.setTimeout(() => listEnd.current?.scrollIntoView({ block: "end" }), 50);
    };
    listen<MidiIncoming>("midi-in", (e) => {
      setLast(e.payload);
      if (!seen.current) return;
      seen.current.push(e.payload);
      if (learnRef.current === null) return;
      learned(learnKind(seen.current, false));
      if (learnRef.current === null || wait) return;
      // The other half of a 14-bit fader comes at once or not at all.
      wait = window.setTimeout(() => {
        wait = 0;
        learned(learnKind(seen.current ?? [], true));
      }, PAIR_WAIT);
    }).then((u) => {
      if (cancelled) u();
      else unlisten = u;
    }, console.warn);
    return () => {
      cancelled = true;
      window.clearTimeout(wait);
      unlisten?.();
      api.midiWatch(false).catch(console.warn);
      api.midiLearn(false).catch(console.warn);
    };
  }, []);

  // One thing at a time; meanwhile messages come here instead of running scripts.
  const learn = (what: "new" | number | null, turn: Turning | null = null) => {
    seen.current = what !== null || turn ? [] : null;
    learnRef.current = what;
    setLearning(what);
    setTurning(turn);
    api.midiLearn(what !== null || turn !== null).catch(console.warn);
  };
  const turned = async () => {
    const steps = turnSteps(turning!.rows, seen.current ?? []);
    if (steps < TURN_MIN || steps > TURN_MAX) {
      seen.current = [];
      return useStore.getState().notify("Джог не двигался — попробуйте ещё раз");
    }
    const { ready: id, row: own } = turning!;
    learn(null);
    setError(null);
    try {
      if (id !== undefined) {
        await api.controllerTurn(id, steps);
        await refreshReady();
      } else setRows((rs) => rs && rs.map((r) => (r.id === own ? { ...r, map: { ...r.map, script: withTurn(r.map.script, steps) } } : r)));
      useStore.getState().notify(`Оборот джога: ${stepsText(steps)}`);
    } catch (e) {
      setError(String(e));
    }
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
  useEffect(() => onDirty(dirty), [dirty, onDirty]);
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
  const measureReady = (m: ReadyMapping) => learn(null, { ready: m.id, rows: m.rows.map((r) => ({ ...r, device: m.device ?? r.device })) });

  return (
    <>
      <div className="midi-devices">
        {devices.length ? (
          devices.map((d) => (
            <span key={d.name} className="midi-device" title={d.output ? "Подключено, подсветка работает" : "Подключено, без обратной связи (подсветки)"}>
              <i className="dot on" />
              {d.name}
              {d.output && <small>свет</small>}
              {ready
                .filter((m) => m.device === d.name)
                .map((m) => (
                  <ReadyLine key={m.id} m={m} onMeasure={() => measureReady(m)} />
                ))}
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
        <MappingFiles
          kind="midi"
          devices={devices.map((d) => ({ id: d.name, name: d.name }))}
          unsaved={dirty}
          onImported={() => setReadyOpen(true)}
          onError={setError}
        />
      </div>
      {turning && <TurnMeter rows={turning.rows} seen={seen} onDone={turned} onCancel={() => learn(null)} />}
      <div className="midi-rows">
        {rows === null ? null : rows.length === 0 ? (
          <p className="hint">
            Своих строк пока нет. Нажмите «Выучить» и троньте кнопку, фейдер или ручку на контроллере — появится строка, останется написать, что она делает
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
              onMeasure={() => learn(null, { row: r.id, rows: [r.map] })}
              onChange={(p) => update(r.id, p)}
              onValid={(v) => setValid(r.id, v)}
              onRemove={() => remove(r.id)}
            />
          ))
        )}
        <div ref={listEnd} />
      </div>
      <ReadySection
        list={ready}
        about="Такой контроллер работает сразу, как его подключить. Маппинги составлены по документам производителей."
        open={readyOpen}
        onOpen={setReadyOpen}
        onMeasure={measureReady}
        onAdopted={(maps) => {
          // The new ones are at the end: what was changed here and not saved stays.
          const was = (JSON.parse(saved) as MidiMap[]).length;
          setRows((rs) => [...(rs ?? []), ...maps.slice(was).map(row)]);
          setSaved(JSON.stringify(maps));
        }}
      />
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
    </>
  );
}

/** What is measured: the rows with the jog, and where the result goes. */
interface Turning {
  rows: MidiMap[];
  ready?: string;
  row?: number;
}

/** «Замерить оборот»: counts the jog's steps while it is turned once. */
function TurnMeter({ rows, seen, onDone, onCancel }: { rows: MidiMap[]; seen: React.RefObject<MidiIncoming[] | null>; onDone(): void; onCancel(): void }) {
  const [steps, setSteps] = useState(0);
  useEffect(() => {
    const t = window.setInterval(() => setSteps(turnSteps(rows, seen.current ?? [])), 150);
    return () => window.clearInterval(t);
  }, [rows, seen]);
  return (
    <div className="turn-meter">
      <span>Поверните джог ровно на один оборот и нажмите «Готово»</span>
      <b>{stepsText(steps)}</b>
      <button className="small primary" onClick={onDone}>
        Готово
      </button>
      <button className="small" onClick={onCancel}>
        Отмена
      </button>
    </div>
  );
}

function MapRow({
  r,
  devices,
  learning,
  onLearn,
  onMeasure,
  onChange,
  onValid,
  onRemove,
}: {
  r: Row;
  devices: string[];
  learning: boolean;
  onLearn(): void;
  onMeasure(): void;
  onChange(p: Partial<MidiMap>): void;
  onValid(v: boolean): void;
  onRemove(): void;
}) {
  const m = r.map;
  const names = m.device && !devices.includes(m.device) ? [...devices, m.device] : devices;
  const top = m.kind === "cc14" ? 31 : 127;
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
        <select
          value={m.kind}
          onChange={(e) => {
            const kind = e.target.value as MidiKind;
            onChange(kind === "cc14" ? { kind, number: m.number % 32 } : { kind });
          }}
          title={m.kind === "cc14" ? `Точный фейдер из двух контроллеров: CC ${m.number} и ${m.number + 32}` : "Тип сообщения"}
        >
          <option value="note">Нота</option>
          <option value="cc">CC</option>
          <option value="cc14">CC, 14 бит</option>
          <option value="pitch">Pitch bend</option>
        </select>
        {m.kind !== "pitch" && (
          <input className="text-input num" type="number" min={0} max={top} value={m.number} onChange={(e) => onChange({ number: num(e.target.value, top) })} title="Номер ноты или контроллера" />
        )}
        <label className="midi-ch" title="MIDI-канал">
          кан.
          <input className="text-input num" type="number" min={1} max={16} value={m.channel + 1} onChange={(e) => onChange({ channel: num(e.target.value, 16) - 1 })} />
        </label>
        <button className={`small learn ${learning ? "on" : ""}`} onClick={onLearn} title="Выучить: нажать кнопку или двинуть ручку на контроллере">
          {learning ? "Жду…" : "Выучить"}
        </button>
        <select value={m.mode} onChange={(e) => onChange({ mode: e.target.value as MidiMode })} title={MIDI_MODES.find((x) => x.id === m.mode)?.help}>
          {MIDI_MODES.map((x) => (
            <option key={x.id} value={x.id} title={x.help}>
              {x.label}
            </option>
          ))}
        </select>
        <select value={m.deck ?? ""} onChange={(e) => onChange({ deck: e.target.value === "" ? null : Number(e.target.value) })} title="Для какой деки скрипт">
          {DECK_NAMES.map((n, d) => (
            <option key={d} value={d}>
              Дека {n}
            </option>
          ))}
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
            <input type="checkbox" checked={m.led} disabled={m.kind === "pitch" || m.kind === "cc14"} onChange={(e) => onChange({ led: e.target.checked })} />
            свет
          </label>
        )}
        {m.led && m.light?.color && (
          <input type="color" className="pad-light" value={m.light.color} onChange={(e) => onChange({ light: { ...m.light!, color: e.target.value } })} title="Цвет пэда, когда он горит. Хот-кью светит своим цветом" />
        )}
        <button className="icon-btn small-x" onClick={onRemove} title="Удалить строку">
          ×
        </button>
      </div>
      <ScriptField value={m.script} onChange={(script) => onChange({ script })} onValid={onValid} placeholder={PLACEHOLDER[m.mode]} />
      {isJog(m) && (
        <button className="link" onClick={onMeasure} title="Посчитать шаги за один оборот и записать их в скрипт">
          Замерить оборот
        </button>
      )}
    </div>
  );
}

const OSC_EXAMPLES: [string, string][] = [
  ["/dj/a/play", "кнопка play деки A (1 — нажата, 0 — отпущена; без числа — нажатие)"],
  ["/dj/a/pfl/set 1", "переключатель для toggle-кнопки: 1 — включить, 0 — выключить"],
  ["/dj/b/volume 0.8", "фейдер деки B, 0…1"],
  ["/dj/mix/crossfader 0.5", "кроссфейдер, 0…1"],
  ["/dj/a/hotcue/3", "слова после действия — его аргументы"],
  ["/dj/a/jog -2", "энкодеры: browse, jog, loop_size — шагами"],
  ['/dj/run "A sync; B play"', "любой скрипт"],
];

function SyncTab({ onClose: close, onDirty, active }: { onClose(): void; onDirty(d: boolean): void; active: boolean }) {
  const [view, setView] = useState<SyncView | null>(null);
  const [draft, setDraft] = useState<SyncSettings | null>(null);
  const [saved, setSaved] = useState("");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api.syncGet().then((v) => {
      setView(v);
      setDraft(v.settings);
      setSaved(JSON.stringify(v.settings));
    }, console.warn);
  }, []);
  // Live status while the tab is shown.
  useEffect(() => {
    if (!active) return;
    const t = window.setInterval(() => api.syncGet().then(setView, console.warn), 500);
    return () => window.clearInterval(t);
  }, [active]);

  const dirty = draft !== null && JSON.stringify(draft) !== saved;
  useEffect(() => onDirty(dirty), [dirty, onDirty]);
  if (!view || !draft) return null;
  const clock = draft.clock;
  const osc = draft.osc;
  const setClock = (p: Partial<SyncSettings["clock"]>) => setDraft({ ...draft, clock: { ...clock, ...p } });
  const setOsc = (p: Partial<SyncSettings["osc"]>) => setDraft({ ...draft, osc: { ...osc, ...p } });
  const toggleOut = (name: string, on: boolean) => setClock({ outputs: on ? [...clock.outputs, name] : clock.outputs.filter((o) => o !== name) });
  const outputs = [...new Set([...view.outputs, ...clock.outputs])];
  const port = (v: string) => Math.max(0, Math.min(65535, Math.round(Number(v) || 0)));
  const save = async () => {
    setError(null);
    try {
      await api.syncSet(draft);
      setSaved(JSON.stringify(draft));
    } catch (e) {
      setError(String(e));
    }
  };
  const c = view.clock;
  const deckName = c.deck === null ? "нет деки с сеткой" : `ведёт дека ${DECK_NAMES[c.deck]}`;

  return (
    <>
      <section className="sync-section">
        <div className="sync-head">
          <h3>MIDI Clock</h3>
          {c.enabled && (
            <span className="sync-status">
              <b>{c.bpm.toFixed(1)}</b> BPM · {deckName} · {c.running ? "идёт" : c.starting ? "старт с такта…" : "стоит"}
            </span>
          )}
          <button className="small" onClick={() => api.clockStart(true)} disabled={!c.enabled} title="Start с ближайшего такта ведущей деки (если она стоит — сразу)">
            Start
          </button>
          <button className="small" onClick={() => api.clockStart(false)} disabled={!c.enabled}>
            Stop
          </button>
        </div>
        <label className="check">
          <input type="checkbox" checked={clock.enabled} onChange={(e) => setClock({ enabled: e.target.checked })} />
          Отправлять MIDI Clock — 24 импульса на долю ведущей деки, в её фазе
        </label>
        <div className="sync-grid">
          <span>Ведущая дека</span>
          <select value={clock.leader} onChange={(e) => setClock({ leader: e.target.value as SyncSettings["clock"]["leader"] })}>
            <option value="auto">Авто — та, что звучит</option>
            {DECK_NAMES.map((n) => (
              <option key={n} value={n.toLowerCase()}>
                {n}
              </option>
            ))}
          </select>
          <span>Куда</span>
          <div className="sync-outputs">
            {view.virtualPort && (
              <label className="check" title="Его видят Ableton Live, Logic, Bitwig и другие программы на этом компьютере">
                <input type="checkbox" checked={clock.virtualPort} onChange={(e) => setClock({ virtualPort: e.target.checked })} />
                Виртуальный порт «DJ Mode Clock»
              </label>
            )}
            {outputs.map((o) => (
              <label key={o} className={`check ${view.outputs.includes(o) ? "" : "absent"}`}>
                <input type="checkbox" checked={clock.outputs.includes(o)} onChange={(e) => toggleOut(o, e.target.checked)} />
                {o}
                {!view.outputs.includes(o) && " (не подключён)"}
              </label>
            ))}
            {!outputs.length && <span className="hint">{view.virtualPort ? "Других MIDI-выходов нет." : "Нет MIDI-выходов. Для программ на этом компьютере подойдёт loopMIDI."}</span>}
          </div>
          <span>Задержка</span>
          <div className="sync-inline">
            <input className="text-input num" type="number" min={-500} max={500} step={1} value={clock.delayMs} onChange={(e) => setClock({ delayMs: Number(e.target.value) || 0 })} />
            мс <span className="hint">— если внешний инструмент спешит относительно звука, увеличьте</span>
          </div>
        </div>
        <label className="check">
          <input type="checkbox" checked={clock.follow} onChange={(e) => setClock({ follow: e.target.checked })} />
          Start и Stop вместе с ведущей декой (Start — с ближайшего такта)
        </label>
        {c.error && <p className="error">Виртуальный порт: {c.error}</p>}
      </section>

      <section className="sync-section">
        <div className="sync-head">
          <h3>OSC</h3>
          <span className="sync-status">
            {view.osc.error ? (
              <span className="bad">{view.osc.error}</span>
            ) : view.osc.listening ? (
              <>
                слушает порт {osc.port}
                {view.ip && !osc.localOnly && (
                  <>
                    {" "}
                    · адрес компьютера <b>{view.ip}</b>
                  </>
                )}
                {view.osc.sender && <> · пишет {view.osc.sender}</>}
              </>
            ) : (
              "выключен"
            )}
          </span>
        </div>
        <div className="sync-grid">
          <span>Приём</span>
          <div className="sync-inline">
            <label className="check">
              <input type="checkbox" checked={osc.enabled} onChange={(e) => setOsc({ enabled: e.target.checked })} />
              Принимать OSC на порту
            </label>
            <input className="text-input num wide-num" type="number" min={1024} max={65535} value={osc.port} onChange={(e) => setOsc({ port: port(e.target.value) })} />
            <label className="check" title="Тогда управлять можно только программами на этом компьютере">
              <input type="checkbox" checked={osc.localOnly} onChange={(e) => setOsc({ localOnly: e.target.checked })} />
              только с этого компьютера
            </label>
          </div>
          <span>Ответ</span>
          <div className="sync-inline">
            <input className="text-input ip" value={osc.feedbackHost} placeholder="тому, кто прислал" onChange={(e) => setOsc({ feedbackHost: e.target.value })} title="IP-адрес планшета или программы, куда слать состояние" />
            порт
            <input className="text-input num wide-num" type="number" min={1024} max={65535} value={osc.feedbackPort} onChange={(e) => setOsc({ feedbackPort: port(e.target.value) })} />
          </div>
        </div>
        <TouchOscRow osc={osc} ip={view.ip} />
        {osc.enabled && !osc.localOnly && <p className="hint warn">Пока OSC включён, программой может управлять любое устройство в вашей сети.</p>}
        <table className="osc-examples">
          <tbody>
            {OSC_EXAMPLES.map(([a, h]) => (
              <tr key={a}>
                <td>
                  <code>{a}</code>
                </td>
                <td>{h}</td>
              </tr>
            ))}
          </tbody>
        </table>
        <p className="hint">
          Обратно на те же адреса приходит состояние (1/0 для кнопок, 0…1 для фейдеров), а также <code>/dj/a/title</code>, <code>artist</code>, <code>bpm</code>,{" "}
          <code>elapsed</code>, <code>remaining</code>, <code>progress</code>, <code>playing</code>.
        </p>
      </section>
      {error && <p className="error">{error}</p>}
      <footer>
        <span className="hint" />
        <button className="small" onClick={close}>
          {dirty ? "Отмена" : "Закрыть"}
        </button>
        <button className="small primary" onClick={save} disabled={!dirty}>
          Сохранить
        </button>
      </footer>
    </>
  );
}

/** Ready screens for the TouchOSC app. */
function TouchOscRow({ osc, ip }: { osc: SyncSettings["osc"]; ip: string | null }) {
  const notify = useStore((s) => s.notify);
  const store = async (kind: "phone" | "tablet") => {
    const path = await saveFile({
      defaultPath: `DJ Mode — ${kind === "phone" ? "телефон" : "планшет"}.tosc`,
      title: "Сохранить раскладку для TouchOSC",
      filters: [{ name: "TouchOSC", extensions: ["tosc"] }],
    });
    if (path) api.oscLayoutSave(kind, path).then(() => notify("Раскладка сохранена"), (e) => notify(String(e)));
  };
  return (
    <div className="touch-osc">
      <span>Раскладка для TouchOSC</span>
      <button className="small" onClick={() => store("phone")}>
        Для телефона…
      </button>
      <button className="small" onClick={() => store("tablet")}>
        Для планшета…
      </button>
      <p className="hint">
        Откройте файл в TouchOSC (не Mk1). В его настройках: Connections → OSC, UDP, Host — <code>{ip ?? "адрес этого компьютера"}</code>, Send Port — <code>{osc.port}</code>, Receive
        Port — <code>{osc.feedbackPort}</code>. Приём OSC здесь должен быть включён{osc.localOnly && ", а «только с этого компьютера» — снято"}. Проверено по описанию формата, не в самом
        приложении.
      </p>
    </div>
  );
}

/** The phone remote: on or off, the QR code with the key, who is connected. */
function RemoteTab({ onClose: close, active }: { onClose(): void; active: boolean }) {
  const [view, setView] = useState<RemoteView | null>(null);
  const [port, setPort] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [askKey, setAskKey] = useState(false);
  const notify = useStore((s) => s.notify);

  // Fresh when shown (the network may have changed), then as phones come and go.
  useEffect(() => {
    if (!active) return;
    api.remoteGet().then((v) => {
      setView(v);
      setPort((p) => p || String(v.port));
    }, console.warn);
  }, [active]);
  useEffect(() => {
    const un = listen<RemoteView>("remote-status", (e) => setView(e.payload));
    return () => void un.then((f) => f());
  }, []);
  if (!view) return null;

  const portNum = Math.round(Number(port));
  const portOk = portNum >= 1024 && portNum <= 65535;
  const apply = async (call: Promise<RemoteView>) => {
    setError(null);
    try {
      setView(await call);
    } catch (e) {
      setError(String(e));
    }
  };
  const setEnabled = (on: boolean) => {
    if (on && !portOk) return setError("Порт — от 1024 до 65535");
    apply(api.remoteSet(on, portOk ? portNum : view.port));
  };
  const portDone = () => {
    if (portOk && portNum !== view.port) apply(api.remoteSet(view.enabled, portNum));
    else if (!portOk) setPort(String(view.port));
  };
  const copy = () => {
    if (!view.link) return;
    navigator.clipboard.writeText(view.link).then(
      () => notify("Ссылка скопирована"),
      () => notify("Не удалось скопировать — выделите ссылку вручную"),
    );
  };
  const qr = view.link ? renderSVG(view.link, { ecc: "M", pixelSize: 6, whiteColor: "#ffffff", blackColor: "#0b0d12" }) : "";
  const status = view.error ? (
    <span className="bad">ошибка</span>
  ) : view.listening ? (
    <>
      работает на порту {view.port} · {view.phones.length ? `подключено: ${view.phones.length}` : "телефонов пока нет"}
    </>
  ) : (
    "выключен"
  );

  return (
    <>
      <section className="sync-section remote-section">
        <div className="sync-head">
          <h3>Пульт с телефона</h3>
          <span className="sync-status">{status}</span>
        </div>
        <p className="hint">Телефон или планшет в той же сети Wi-Fi открывает пульт прямо в браузере — ставить ничего не нужно. Деки, микшер, пэды, сэмплер, поиск треков и загрузка на деки.</p>
        <div className="sync-inline">
          <label className="check">
            <input type="checkbox" checked={view.enabled} onChange={(e) => setEnabled(e.target.checked)} />
            Включить пульт на порту
          </label>
          <input
            className="text-input num wide-num"
            type="number"
            min={1024}
            max={65535}
            value={port}
            onChange={(e) => setPort(e.target.value)}
            onBlur={portDone}
            onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
          />
        </div>
        {view.listening && view.link && (
          <div className="remote-pair">
            <div className="remote-qr" dangerouslySetInnerHTML={{ __html: qr }} />
            <div className="remote-info">
              <p>Наведите камеру телефона на код или откройте на нём ссылку:</p>
              <div className="remote-link-row">
                <code className="remote-link">{view.link}</code>
                <button className="small" onClick={copy}>
                  Копировать
                </button>
              </div>
              {view.offline && <p className="hint warn">Компьютер не подключён к сети — пульт откроется только на нём самом.</p>}
              <h4>Подключены</h4>
              {view.phones.length ? (
                <ul className="remote-phones">
                  {view.phones.map((p) => (
                    <li key={p.id}>
                      {p.device} <span className="hint">— {p.ip}</span>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="hint">Пока никого.</p>
              )}
              {askKey ? (
                <div className="remote-ask">
                  <span>Все подключённые телефоны отключатся, понадобится новый QR-код.</span>
                  <button
                    className="small danger"
                    onClick={() => {
                      setAskKey(false);
                      apply(api.remoteNewKey());
                    }}
                  >
                    Выдать новый ключ
                  </button>
                  <button className="small" onClick={() => setAskKey(false)}>
                    Отмена
                  </button>
                </div>
              ) : (
                <button className="small" onClick={() => setAskKey(true)}>
                  Новый ключ…
                </button>
              )}
            </div>
          </div>
        )}
        {view.error && <p className="error">{view.error}</p>}
        {error && <p className="error">{error}</p>}
        <p className="hint">
          В ссылке — ключ: с ним телефон управляет программой. Без ключа страница открывается, но ничего не делает. Если ссылка попала к чужим, выдайте новый ключ. Перематывать с
          телефона можно, только когда дека стоит.
        </p>
      </section>
      <footer>
        <span className="hint" />
        <button className="small" onClick={close}>
          Закрыть
        </button>
      </footer>
    </>
  );
}
