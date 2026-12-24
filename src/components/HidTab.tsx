// HID controllers: which of them to open, and what their controls do.
import { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/api";
import { bytesOf, changedBytes, describeHid, invertHelp, openHid, sameControl, sameHidMaps } from "../lib/controllersInfo";
import { plural } from "../lib/format";
import { DECK_NAMES, refreshHid, useStore } from "../lib/store";
import type { HidFound, HidIncoming, HidLearn, HidMap, HidMode, HidSettings } from "../lib/types";
import { MappingFiles, ReadyLine, ReadySection } from "./ReadyMappings";
import { ScriptDocs, ScriptField } from "./ScriptField";

const HID_MODES: { id: HidMode; label: string; help: string }[] = [
  { id: "button", label: "Кнопка", help: "Нажата, пока значение не 0" },
  { id: "fader", label: "Фейдер / ручка", help: "Значение от наименьшего до наибольшего задаёт уровень" },
  { id: "counter", label: "Энкодер, счётчик", help: "Бесконечная ручка: число растёт или убывает и идёт по кругу" },
  { id: "delta", label: "Энкодер, шаги", help: "Бесконечная ручка: в каждом отчёте — сколько шагов сделано, со знаком" },
];

const PLACEHOLDER: Record<HidMode, string> = { button: "play", fader: "volume", counter: "jog", delta: "browse" };

interface Row {
  id: number;
  map: HidMap;
  valid: boolean;
}

let nextId = 1;
const row = (map: HidMap): Row => ({ id: nextId++, map, valid: false });

const LEARN_TEXT: Record<"quiet" | "move", string> = {
  quiet: "Не трогайте контроллер…",
  move: "Нажмите кнопку или проведите ручку от края до края…",
};

export function HidTab({ onClose: close, onDirty, active }: { onClose(): void; onDirty(d: boolean): void; active: boolean }) {
  const hid = useStore((s) => s.hid);
  const mappings = useStore((s) => s.readyMappings);
  const ready = useMemo(() => mappings.filter((m) => m.kind === "hid"), [mappings]);
  const [readyOpen, setReadyOpen] = useState(false);
  const [rows, setRows] = useState<Row[] | null>(null);
  /** The saved rows this list came from. */
  const from = useRef<HidMap[]>([]);
  const [picked, setPicked] = useState("");
  /** Learning: a new row, or a new place for this one. */
  const [learning, setLearning] = useState<{ row: number | null; device: string; phase: "quiet" | "move" } | null>(null);
  const learnRef = useRef(learning);
  learnRef.current = learning;
  const [docs, setDocs] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const listEnd = useRef<HTMLDivElement>(null);

  useEffect(() => void refreshHid(), []);
  const stored = hid?.settings.maps;
  useEffect(() => {
    if (!stored) return;
    // Changed elsewhere (a ready mapping was copied): what is being edited
    // here stays, and the new rows come after it.
    const was = from.current;
    from.current = stored;
    setRows((rs) => {
      if (rs && sameHidMaps(clean(rs), stored)) return rs;
      if (!rs || sameHidMaps(clean(rs), was)) return stored.map(row);
      return sameHidMaps(stored.slice(0, was.length), was) ? [...rs, ...stored.slice(was.length).map(row)] : rs;
    });
  }, [stored]);

  useEffect(() => {
    const un = listen<HidLearn>("hid-learn", (e) => {
      const p = e.payload;
      const l = learnRef.current;
      if (!l || p.device !== l.device) return;
      if (p.phase === "quiet" || p.phase === "move") return setLearning({ ...l, phase: p.phase });
      learnRef.current = null;
      setLearning(null);
      if (p.phase === "failed" || !p.found) return setError(p.error ?? "Не разобрать: двигайте только один орган");
      const found = p.found;
      setRows((rs) => place(rs ?? [], l.row, p.device, found));
      if (l.row === null) window.setTimeout(() => listEnd.current?.scrollIntoView({ block: "end" }), 50);
    });
    return () => {
      void un.then((f) => f());
      if (learnRef.current) api.hidLearn(null).catch(console.warn);
    };
  }, []);

  const maps = rows ? clean(rows) : [];
  const dirty = rows !== null && !sameHidMaps(maps, stored ?? []);
  useEffect(() => onDirty(dirty), [dirty, onDirty]);

  if (!hid) return <p className="hint">Список HID-устройств пока не получен.</p>;
  if (!hid.supported) return <p className="hint">На этой системе HID-контроллеры не поддерживаются: только Mac и Windows.</p>;

  const settings = hid.settings;
  const store = async (next: HidSettings) => {
    setError(null);
    // The boxes at once; the rows only when they are saved indeed.
    useStore.setState((s) => ({ hid: s.hid && { ...s.hid, settings: { ...next, maps: s.hid.settings.maps } } }));
    try {
      await api.hidSet(next);
    } catch (e) {
      setError(String(e));
    }
    await refreshHid();
  };
  const pick = (id: string, on: boolean) => store({ ...settings, picked: on ? [...settings.picked, id] : settings.picked.filter((x) => x !== id) });
  const learn = (what: number | null, device: string) => {
    setError(null);
    learnRef.current = learning ? null : { row: what, device, phase: "quiet" };
    setLearning(learnRef.current);
    api.hidLearn(learnRef.current && device).catch((e) => {
      setLearning(null);
      setError(String(e));
    });
  };
  const update = (id: number, patch: Partial<HidMap>) => setRows((rs) => rs && rs.map((r) => (r.id === id ? { ...r, map: { ...r.map, ...patch } } : r)));
  const setValid = (id: number, valid: boolean) => setRows((rs) => rs && rs.map((r) => (r.id === id && r.valid !== valid ? { ...r, valid } : r)));

  const works = openHid(hid);
  const target = works.find((d) => d.id === picked) ?? works[0];
  const known = new Map(hid.devices.map((d) => [d.id, d.name]));
  const names = [...new Set([...works.map((d) => d.id), ...(rows ?? []).map((r) => r.map.device)])].map((id) => ({ id, name: known.get(id) ?? id }));
  const ok = rows !== null && rows.every((r) => r.valid && r.map.script.trim());

  return (
    <>
      <label className="check">
        <input type="checkbox" checked={settings.enabled} onChange={(e) => store({ ...settings, enabled: e.target.checked })} />
        Подключать HID-контроллеры
      </label>
      <p className="hint hid-about">
        Для контроллеров, которые не видны как MIDI. Клавиатуры, мыши, тачпады и ключи безопасности программа не показывает и не открывает. Открывается только то, что отмечено здесь.
      </p>
      {settings.enabled && (
        <div className="hid-devices">
          {hid.devices.map((d) => (
            <div key={d.id} className="hid-device">
              <label className="check" title={d.id}>
                <input type="checkbox" checked={settings.picked.includes(d.id)} onChange={(e) => pick(d.id, e.target.checked)} />
                <i className={d.picked && d.connected && !d.error ? "dot on" : "dot"} />
                <span>
                  {d.name} <small>{d.maker && !d.name.startsWith(d.maker) ? d.maker : ""}</small>
                </span>
                <small>{!d.connected ? "не подключён" : !d.picked ? "" : d.error ? "не открыт" : "работает"}</small>
              </label>
              {ready
                .filter((m) => m.device === d.id)
                .map((m) => (
                  <ReadyLine key={m.id} m={m} />
                ))}
              {d.error && <p className="error">{d.error}</p>}
            </div>
          ))}
          {!hid.devices.length && <p className="hint">HID-контроллеров не найдено. Если контроллер виден на вкладке «Контроллеры MIDI», HID ему не нужен.</p>}
          {hid.hidden > 0 && (
            <p className="hint">
              Скрыто устройств: {hid.hidden} (клавиатуры, мыши и другие, которые нельзя открывать)
            </p>
          )}
        </div>
      )}
      {settings.enabled && (
        <div className="midi-toolbar">
          <button
            className={`small primary ${learning?.row === null ? "learning" : ""}`}
            disabled={!target || (learning !== null && learning.row !== null)}
            onClick={() => target && learn(null, target.id)}
            title={target ? undefined : "Сначала отметьте подключённый контроллер"}
          >
            {learning?.row === null ? `${LEARN_TEXT[learning.phase]} (отмена)` : "+ Выучить"}
          </button>
          {works.length > 1 && !learning && (
            <select value={target?.id} onChange={(e) => setPicked(e.target.value)} title="На каком контроллере">
              {works.map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name}
                </option>
              ))}
            </select>
          )}
          <span className="hid-files" />
          <MappingFiles kind="hid" devices={names} unsaved={dirty} onImported={() => setReadyOpen(true)} onError={setError} />
        </div>
      )}
      {settings.enabled && active && works.length > 0 && <Monitor names={known} />}
      {(settings.enabled || maps.length > 0) && (
        <div className="midi-rows hid-rows">
          {!rows?.length ? (
            <p className="hint">
              Своих строк пока нет. Нажмите «Выучить» и троньте один орган на контроллере — появится строка, останется написать, что она делает (например, <code>play</code> или{" "}
              <code>volume</code>).
            </p>
          ) : (
            rows.map((r) => (
              <HidRow
                key={r.id}
                r={r}
                devices={names}
                learning={learning?.row === r.id ? LEARN_TEXT[learning.phase] : null}
                canLearn={works.some((d) => d.id === r.map.device) && (!learning || learning.row === r.id)}
                onLearn={() => learn(r.id, r.map.device)}
                onChange={(p) => update(r.id, p)}
                onValid={(v) => setValid(r.id, v)}
                onRemove={() => setRows(rows.filter((x) => x.id !== r.id))}
              />
            ))
          )}
          <div ref={listEnd} />
        </div>
      )}
      <ReadySection list={ready} about="Такой контроллер работает сразу, как его подключить и отметить выше." open={readyOpen} onOpen={setReadyOpen} onAdopted={() => void refreshHid()} />
      <button className="link" onClick={() => setDocs(!docs)}>
        {docs ? "Скрыть справку" : "Справка: все действия и условия"}
      </button>
      {docs && <ScriptDocs />}
      {error && <p className="error">{error}</p>}
      <footer>
        <span className="hint">Подсветка по HID работает, только если её описывает файл маппинга.</span>
        <button className="small" onClick={close}>
          {dirty ? "Отмена" : "Закрыть"}
        </button>
        <button className="small primary" onClick={() => store({ ...settings, maps })} disabled={!dirty || !ok}>
          Сохранить
        </button>
      </footer>
    </>
  );
}

const clean = (rows: Row[]) => rows.map((r) => ({ ...r.map, script: r.map.script.trim(), label: r.map.label.trim() }));

/** Put what was learned into its row: the one asked for, the one that is this
 * control already, or a new one. */
function place(rows: Row[], id: number | null, device: string, found: HidFound): Row[] {
  const at = id === null ? sameControl(rows.map((r) => r.map), device, found) : rows.findIndex((r) => r.id === id);
  if (at >= 0) return rows.map((r, i) => (i === at ? { ...r, map: { ...r.map, ...found, device } } : r));
  return [...rows, row({ ...found, device, invert: false, deck: 0, script: "", label: "", takeover: true })];
}

/** The last report, byte by byte, with what changed in it. */
function Monitor({ names }: { names: Map<string, string> }) {
  const [shown, setShown] = useState<{ device: string; report: number; bytes: string[]; changed: number[] } | null>(null);
  useEffect(() => {
    // The report before it, of the same kind.
    const before = new Map<string, { hex: string; changed: number[] }>();
    const un = listen<HidIncoming>("hid-in", (e) => {
      const { device, report, hex } = e.payload;
      const key = `${device}/${report}`;
      const was = before.get(key);
      const now = changedBytes(was?.hex, hex);
      const changed = now.length ? now : (was?.changed ?? []);
      before.set(key, { hex, changed });
      setShown({ device, report, bytes: bytesOf(hex), changed });
    });
    api.hidWatch(true).catch(console.warn);
    return () => {
      void un.then((f) => f());
      api.hidWatch(false).catch(console.warn);
    };
  }, []);
  return (
    <div className="hid-monitor">
      {!shown ? (
        <span className="hint">Отчётов пока нет: троньте что-нибудь на контроллере</span>
      ) : (
        <>
          <span className="hid-from">
            {names.get(shown.device) ?? shown.device}
            {shown.report > 0 && ` · отчёт ${shown.report}`}, {shown.bytes.length} {plural(shown.bytes.length, "байт", "байта", "байт")}
          </span>
          <span className="hid-bytes">
            {shown.bytes.map((b, i) => (
              <span key={i} className={shown.changed.includes(i) ? "hid-byte changed" : "hid-byte"} title={`Байт ${i}`}>
                {b}
              </span>
            ))}
          </span>
        </>
      )}
    </div>
  );
}

function HidRow({
  r,
  devices,
  learning,
  canLearn,
  onLearn,
  onChange,
  onValid,
  onRemove,
}: {
  r: Row;
  devices: { id: string; name: string }[];
  learning: string | null;
  canLearn: boolean;
  onLearn(): void;
  onChange(p: Partial<HidMap>): void;
  onValid(v: boolean): void;
  onRemove(): void;
}) {
  const m = r.map;
  const [edit, setEdit] = useState(false);
  const inverts = invertHelp(m.mode);
  const number = (label: string, value: number, max: number, set: (n: number) => void, min = 0) => (
    <label className="midi-ch">
      {label}
      <input className="text-input num" type="number" min={min} max={max} value={value} onChange={(e) => set(Math.max(min, Math.min(max, Math.round(Number(e.target.value) || 0))))} />
    </label>
  );
  return (
    <div className={`midi-row ${learning ? "learning" : ""}`}>
      <div className="midi-row-head">
        <select value={m.device} onChange={(e) => onChange({ device: e.target.value })} title="Устройство">
          {devices.map((d) => (
            <option key={d.id} value={d.id}>
              {d.name}
            </option>
          ))}
        </select>
        <button className={`small ${edit ? "on" : ""}`} onClick={() => setEdit(!edit)} aria-expanded={edit} title="Поправить место вручную. Байты и биты считаются с нуля">
          {describeHid(m)}
        </button>
        <button className={`small learn ${learning ? "on" : ""}`} disabled={!canLearn} onClick={onLearn} title="Выучить место заново">
          {learning ?? "Выучить"}
        </button>
        <select value={m.deck ?? ""} onChange={(e) => onChange({ deck: e.target.value === "" ? null : Number(e.target.value) })} title="Для какой деки скрипт">
          {DECK_NAMES.map((n, d) => (
            <option key={d} value={d}>
              Дека {n}
            </option>
          ))}
          <option value="">Общая</option>
        </select>
        <input className="text-input label" value={m.label} maxLength={60} placeholder="Название" onChange={(e) => onChange({ label: e.target.value })} />
        {m.mode === "fader" && (
          <label className="check" title="Фейдер не прыгает: начинает управлять, когда дойдёт до текущего значения">
            <input type="checkbox" checked={m.takeover} onChange={(e) => onChange({ takeover: e.target.checked })} />
            перехват
          </label>
        )}
        {inverts && (
          <label className="check" title={inverts}>
            <input type="checkbox" checked={m.invert} onChange={(e) => onChange({ invert: e.target.checked })} />
            наоборот
          </label>
        )}
        <button className="icon-btn small-x" onClick={onRemove} title="Удалить строку">
          ×
        </button>
      </div>
      {edit && (
        <div className="midi-row-head hid-place">
          <select value={m.mode} onChange={(e) => onChange({ mode: e.target.value as HidMode })} title={HID_MODES.find((x) => x.id === m.mode)?.help}>
            {HID_MODES.map((x) => (
              <option key={x.id} value={x.id} title={x.help}>
                {x.label}
              </option>
            ))}
          </select>
          {number("отчёт", m.report, 255, (report) => onChange({ report }))}
          {number("байт", m.at >> 3, 1023, (b) => onChange({ at: b * 8 + (m.at & 7) }))}
          {number("бит", m.at & 7, 7, (b) => onChange({ at: (m.at & ~7) + b }))}
          {number("длина, бит", m.len, 16, (len) => onChange({ len }), 1)}
          {m.mode === "fader" && (
            <>
              {number("от", m.min, 65535, (min) => onChange({ min }))}
              {number("до", m.max, 65535, (max) => onChange({ max }))}
            </>
          )}
        </div>
      )}
      <ScriptField value={m.script} onChange={(script) => onChange({ script })} onValid={onValid} placeholder={PLACEHOLDER[m.mode]} />
    </div>
  );
}
