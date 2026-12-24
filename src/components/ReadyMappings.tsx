// Ready mappings: what a known controller does without any setting up. The
// line under a connected device, the list of all of them, and mapping files.
import { useState } from "react";
import { ask, open, save } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { describeHid, describeMessage, sourceHost } from "../lib/controllersInfo";
import { plural } from "../lib/format";
import { DECK_NAMES, refreshReady, useStore } from "../lib/store";
import type { MidiMap, MidiMode, ReadyMapping } from "../lib/types";

export const MIDI_MODES: { id: MidiMode; label: string; help: string }[] = [
  { id: "button", label: "Кнопка", help: "Нажата — нота или значение больше 0, отпущена — note off или 0" },
  { id: "fader", label: "Фейдер / ручка", help: "Значение 0…127 (pitch bend и 14 бит — 0…16383) задаёт уровень; 64 — ровно середина" },
  { id: "twos", label: "Энкодер 1 / 127", help: "Бесконечная ручка: 1, 2… — вперёд, 127, 126… — назад" },
  { id: "offset", label: "Энкодер 65 / 63", help: "Бесконечная ручка: 65, 66… — вперёд, 63, 62… — назад" },
  { id: "sign", label: "Энкодер 1 / 65", help: "Бесконечная ручка: 1, 2… — вперёд, 65, 66… — назад" },
];

const FILTERS = [{ name: "Маппинг", extensions: ["json"] }];

export const stepsText = (n: number) => `${n} ${plural(n, "шаг", "шага", "шагов")}`;

const notify = (text: string) => useStore.getState().notify(text);
const fail = (e: unknown) => notify(String(e));

export const readyName = (m: ReadyMapping) => (m.maker && !m.name.startsWith(m.maker) ? `${m.maker} ${m.name}` : m.name);
const tried = (m: ReadyMapping) => (m.tested ? "проверено на устройстве" : "не проверено на устройстве");

function switchReady(m: ReadyMapping, on: boolean) {
  useStore.setState((s) => ({ readyMappings: s.readyMappings.map((x) => (x.id === m.id ? { ...x, on } : x)) }));
  api.controllerReadySet(m.id, on).catch(fail).finally(refreshReady);
}

/** Under a connected device: the ready mapping it runs. */
export function ReadyLine({ m, onMeasure }: { m: ReadyMapping; onMeasure?(): void }) {
  return (
    <span className="ready-line">
      <label className="check" title="Своя строка для той же кнопки заменяет готовую, остальное работает">
        <input type="checkbox" checked={m.on} onChange={(e) => switchReady(m, e.target.checked)} />
        Готовый маппинг: {readyName(m)} · {tried(m)}
      </label>
      {onMeasure && m.on && !m.measured && m.turn !== null && (
        <button className="link" onClick={onMeasure} title="Скретч может идти быстрее или медленнее руки: замерьте оборот">
          Замерить оборот
        </button>
      )}
    </span>
  );
}

/** Every known model. */
export function ReadySection({
  list,
  about,
  open: shown,
  onOpen,
  onMeasure,
  onAdopted,
}: {
  list: ReadyMapping[];
  about: string;
  open: boolean;
  onOpen(open: boolean): void;
  onMeasure?(m: ReadyMapping): void;
  /** All own MIDI rows, the copied ones at the end. */
  onAdopted(maps: MidiMap[]): void;
}) {
  if (!list.length) return null;
  return (
    <details className="ready-list" open={shown} onToggle={(e) => onOpen(e.currentTarget.open)}>
      <summary>
        Готовые маппинги <span>{list.length}</span>
      </summary>
      <p className="hint">{about}</p>
      {list.map((m) => (
        <ReadyItem key={m.id} m={m} onMeasure={onMeasure && (() => onMeasure(m))} onAdopted={onAdopted} />
      ))}
    </details>
  );
}

function ReadyItem({ m, onMeasure, onAdopted }: { m: ReadyMapping; onMeasure?(): void; onAdopted(maps: MidiMap[]): void }) {
  const [shown, setShown] = useState(false);
  const host = m.source ? sourceHost(m.source.url) : "";
  const adopt = () =>
    api.controllerAdopt(m.id).then((maps) => {
      onAdopted(maps);
      notify(`«${m.name}»: строки скопированы в свои, готовый маппинг выключен`);
      refreshReady();
    }, fail);
  const remove = async () => {
    if (!(await ask(`Удалить маппинг «${m.name}»?`, { title: "Удалить маппинг", kind: "warning" }))) return;
    api.controllerRemove(m.id).then(refreshReady, fail);
  };
  const forget = () => api.controllerTurn(m.id, 0).then(refreshReady, fail);
  const copy = () => navigator.clipboard.writeText(m.source!.url).then(() => notify("Ссылка на документ скопирована"), fail);
  return (
    <div className="ready-item">
      <div className="ready-head">
        <b>{readyName(m)}</b>
        <span className={m.device && m.on ? "ready-state on" : "ready-state"}>{m.device ? (m.on ? "подключён, работает" : "подключён, маппинг выключен") : "не подключён"}</span>
        <button className="small" onClick={() => setShown(!shown)} aria-expanded={shown}>
          {shown ? "Скрыть" : "Показать"}
        </button>
        <button className="small" disabled={!m.device} onClick={adopt} title={m.device ? "Строки станут вашими: их можно менять. Готовый маппинг выключится" : "Сначала подключите контроллер"}>
          Скопировать в свои
        </button>
        {m.imported && (
          <button className="small danger" onClick={remove}>
            Удалить
          </button>
        )}
      </div>
      <div className="ready-about">
        {tried(m)}
        {m.imported && " · из файла"}
        {m.source && host && (
          <>
            {" · источник: "}
            <button className="link" onClick={copy} title={`${m.source.title}\n${m.source.url}\nЩелчок — скопировать ссылку`}>
              {host}
            </button>
          </>
        )}
      </div>
      {m.note && <p className="ready-note">{m.note}</p>}
      {m.turn !== null && (
        <div className="ready-turn">
          {m.measured ? `Оборот джога: ${stepsText(m.turn)}, замерено.` : "Оборот джога не замерен."}
          {onMeasure && (
            <button
              className="link"
              disabled={!m.device || !m.on}
              onClick={onMeasure}
              title={!m.device ? "Сначала подключите контроллер" : "Скретч может идти быстрее или медленнее руки: замерьте оборот"}
            >
              {m.measured ? "Замерить снова" : "Замерить оборот"}
            </button>
          )}
          {m.measured && (
            <button className="link" onClick={forget}>
              Забыть замер
            </button>
          )}
        </div>
      )}
      {shown && <ReadyRows m={m} />}
    </div>
  );
}

/** What it consists of; nothing can be changed here. */
function ReadyRows({ m }: { m: ReadyMapping }) {
  const rows = [
    ...m.rows.map((r) => ({ ...r, place: describeMessage(r), how: MIDI_MODES.find((x) => x.id === r.mode)?.label, color: r.light?.color ?? r.light?.idle })),
    ...m.hidRows.map((r) => ({ ...r, place: describeHid(r), how: "", led: false, color: null })),
  ];
  return (
    <div className="ready-rows">
      <table>
        <tbody>
          {rows.map((r, i) => (
            <tr key={i}>
              <td>{r.label}</td>
              <td>{r.place}</td>
              <td>{r.how}</td>
              <td>{r.deck === null ? "" : DECK_NAMES[r.deck]}</td>
              <td>
                <code>{r.script}</code>
              </td>
              <td>{r.led && (r.color ? <i className="ready-color" style={{ background: r.color }} title={`Свет ${r.color}`} /> : "свет")}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** «Импорт…» and «Экспорт…»: mapping files. */
export function MappingFiles({
  kind,
  devices,
  unsaved,
  onImported,
  onError,
}: {
  /** The tab it is on. */
  kind: ReadyMapping["kind"];
  devices: { id: string; name: string }[];
  /** There are changes a file would not have. */
  unsaved: boolean;
  onImported(m: ReadyMapping): void;
  onError(text: string | null): void;
}) {
  const [exporting, setExporting] = useState(false);
  const load = async () => {
    onError(null);
    const path = await open({ multiple: false, directory: false, title: "Открыть маппинг", filters: FILTERS });
    if (typeof path !== "string") return;
    try {
      const m = await api.controllerImport(path);
      notify(`Маппинг «${m.name}» добавлен${m.kind === kind ? "" : m.kind === "hid" ? ", он на вкладке «HID»" : ", он на вкладке «Контроллеры MIDI»"}`);
      await refreshReady();
      onImported(m);
    } catch (e) {
      onError(String(e));
    }
  };
  return (
    <>
      <button className="small" onClick={load} title="Маппинг из файла .json">
        Импорт…
      </button>
      <button
        className={`small ${exporting ? "on" : ""}`}
        disabled={!devices.length}
        onClick={() => setExporting(!exporting)}
        title={devices.length ? "Свои строки устройства и готовые, которые на нём работают, — в файл .json" : "Сначала подключите контроллер"}
      >
        Экспорт…
      </button>
      {exporting && devices.length > 0 && <ExportBar devices={devices} unsaved={unsaved} onError={onError} onDone={() => setExporting(false)} />}
    </>
  );
}

function ExportBar({ devices, unsaved, onError, onDone }: { devices: { id: string; name: string }[]; unsaved: boolean; onError(text: string | null): void; onDone(): void }) {
  const [id, setId] = useState(devices[0].id);
  const [typed, setTyped] = useState<string | null>(null);
  const device = devices.find((d) => d.id === id) ?? devices[0];
  const name = typed ?? device.name;
  const store = async () => {
    onError(null);
    const path = await save({ defaultPath: `${name.trim().replace(/[\\/:*?"<>|]/g, " ")}.json`, title: "Сохранить маппинг", filters: FILTERS });
    if (!path) return;
    try {
      await api.controllerExport(path, device.id, name.trim());
      notify("Маппинг сохранён");
      onDone();
    } catch (e) {
      onError(String(e));
    }
  };
  return (
    <div className="ready-export">
      <select value={device.id} onChange={(e) => setId(e.target.value)} title="Устройство">
        {devices.map((d) => (
          <option key={d.id} value={d.id}>
            {d.name}
          </option>
        ))}
      </select>
      <input className="text-input" value={name} maxLength={60} placeholder="Название маппинга" onChange={(e) => setTyped(e.target.value)} />
      <button className="small primary" disabled={!name.trim()} onClick={store}>
        Сохранить в файл…
      </button>
      <button className="small" onClick={onDone}>
        Отмена
      </button>
      {unsaved && <span className="hint">Несохранённые строки в файл не попадут.</span>}
    </div>
  );
}
