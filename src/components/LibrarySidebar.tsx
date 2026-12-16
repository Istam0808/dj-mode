import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ask, open, save } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { folderName } from "../lib/format";
import { useStore, type Source } from "../lib/store";
import type { HistoryDay, ListView } from "../lib/types";
import { ContextMenu, type MenuItem } from "./ContextMenu";

function same(a: Source, b: Source): boolean {
  if (a.kind !== b.kind) return false;
  switch (a.kind) {
    case "folder":
      return a.path === (b as typeof a).path;
    case "list":
      return a.id === (b as typeof a).id;
    case "history":
      return a.day === (b as typeof a).day;
    default:
      return true;
  }
}

const MONTHS = ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];

function localDay(d: Date): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/** "Сегодня", "Вчера" or "14 декабря" (with the year when not this one). */
export function dayLabel(day: string, now = new Date()): string {
  if (day === localDay(now)) return "Сегодня";
  if (day === localDay(new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1))) return "Вчера";
  const [y, m, d] = day.split("-").map(Number);
  return `${d} ${MONTHS[m - 1]}${y !== now.getFullYear() ? ` ${y}` : ""}`;
}

const fail = (e: unknown) => useStore.getState().notify(String(e));

/** Folders, playlists, the Sidelist and the history: what the browser lists. */
export function LibrarySidebar() {
  const library = useStore((s) => s.library);
  const source = useStore((s) => s.source);
  const lists = useStore((s) => s.lists);
  const days = useStore((s) => s.historyDays);
  const scanning = useStore((s) => s.scanning);
  const dragging = useStore((s) => s.drag != null);
  const openSource = useStore((s) => s.openSource);
  const [editing, setEditing] = useState<number | null>(null);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  const loose = library.tracks.length - library.tracks.filter((t) => t.folder).length;

  const addFolder = async () => {
    const dir = await open({ directory: true, multiple: false, title: "Добавить папку с музыкой" });
    if (typeof dir === "string") api.addFolder(dir).catch(fail);
  };

  const newList = async () => {
    const taken = new Set(lists.map((l) => l.name));
    let name = "Новый плейлист";
    for (let i = 2; taken.has(name); i++) name = `Новый плейлист ${i}`;
    const id = await api.listCreate(name).catch(fail);
    if (typeof id === "number") {
      setEditing(id);
      openSource({ kind: "list", id });
    }
  };

  const listMenu = (e: React.MouseEvent, l: ListView) => {
    e.preventDefault();
    const side = l.kind === "sidelist";
    const items: MenuItem[] = [
      ...(side
        ? [
            {
              label: "Убрать сыгранные",
              disabled: !l.count,
              onClick: () => api.listRemovePlayed(l.id).catch(fail),
            },
            {
              label: "Сохранить как плейлист",
              disabled: !l.count,
              onClick: async () => {
                const id = await api.listSaveAs(l.id, `Sidelist ${new Date().toLocaleDateString("ru-RU")}`).catch(fail);
                if (typeof id === "number") setEditing(id);
              },
            },
          ]
        : [{ label: "Переименовать", onClick: () => setEditing(l.id) }]),
      { label: "Перемешать", disabled: l.count < 2, onClick: () => api.listShuffle(l.id).catch(fail) },
      {
        label: "Экспорт в M3U…",
        disabled: !l.count,
        onClick: async () => {
          const file = await save({
            title: "Экспорт плейлиста",
            defaultPath: `${l.name.replace(/[\\/:*?"<>|]/g, "_")}.m3u8`,
            filters: [{ name: "Плейлист M3U", extensions: ["m3u8", "m3u"] }],
          });
          if (file) api.listExport(l.id, file).then(() => useStore.getState().notify("Плейлист сохранён"), fail);
        },
      },
      {
        label: "Очистить",
        separator: true,
        danger: true,
        disabled: !l.count,
        onClick: async () => {
          if (await ask(`Убрать все треки из «${l.name}»? Сами файлы останутся.`, { title: "Очистить список", kind: "warning" })) {
            api.listClear(l.id).catch(fail);
          }
        },
      },
      ...(side
        ? []
        : [
            {
              label: "Удалить плейлист",
              danger: true,
              onClick: async () => {
                if (await ask(`Удалить плейлист «${l.name}»? Сами файлы останутся.`, { title: "Удалить плейлист", kind: "warning" })) {
                  api.listDelete(l.id).catch(fail);
                }
              },
            },
          ]),
    ];
    setMenu({ x: e.clientX, y: e.clientY, items });
  };

  return (
    <aside className={`folders ${dragging ? "dropping" : ""}`}>
      <button className={`folder ${source.kind === "all" ? "on" : ""}`} onClick={() => openSource({ kind: "all" })}>
        <span className="folder-icon">♫</span> Вся музыка <span className="count">{library.tracks.length}</span>
      </button>
      {library.folders.map((f) => (
        <div key={f} className={`folder ${same(source, { kind: "folder", path: f }) ? "on" : ""}`} title={f}>
          <button className="folder-main" onClick={() => openSource({ kind: "folder", path: f })}>
            <span className="folder-icon">▸</span> {folderName(f)}
          </button>
          <button
            className="folder-remove"
            title="Убрать папку из библиотеки (файлы не удаляются)"
            onClick={async () => {
              const lib = await api.removeFolder(f);
              useStore.setState({ library: lib });
              if (same(source, { kind: "folder", path: f })) openSource({ kind: "all" });
            }}
          >
            ×
          </button>
        </div>
      ))}
      {loose > 0 && (
        <div className="folder-note" title="Треки из плейлистов и импорта, которые лежат вне папок библиотеки">
          + {loose} вне папок
        </div>
      )}
      <div className="folder-actions">
        <button className="small" onClick={addFolder}>
          + Папка
        </button>
        <button className="small" onClick={() => api.rescan()} title="Пересканировать все папки" disabled={!library.folders.length}>
          ⟳
        </button>
      </div>
      {scanning && <div className="scanning">Сканирую {folderName(scanning)}…</div>}

      <div className="side-head">
        <span>Плейлисты</span>
        <button className="side-add" title="Новый плейлист" onClick={newList}>
          +
        </button>
      </div>
      {lists.map((l) =>
        editing === l.id ? (
          <RenameBox
            key={l.id}
            name={l.name}
            onDone={(name) => {
              setEditing(null);
              if (name && name !== l.name) api.listRename(l.id, name).catch(fail);
            }}
          />
        ) : (
          <button
            key={l.id}
            data-list={l.id}
            className={`folder list-item ${l.kind} ${same(source, { kind: "list", id: l.id }) ? "on" : ""}`}
            onClick={() => openSource({ kind: "list", id: l.id })}
            onDoubleClick={() => l.kind !== "sidelist" && setEditing(l.id)}
            onContextMenu={(e) => listMenu(e, l)}
            title={l.kind === "sidelist" ? "Треки на потом. Сюда попадают и загруженные, но не сыгранные" : l.name}
          >
            <span className="folder-icon">{l.kind === "sidelist" ? "◧" : "≡"}</span>
            <span className="list-name">{l.name}</span>
            <span className="count">{l.count || ""}</span>
          </button>
        ),
      )}

      <div className="side-head">
        <button className="side-toggle" onClick={() => setHistoryOpen(!historyOpen)}>
          {historyOpen ? "▾" : "▸"} История
        </button>
      </div>
      {historyOpen &&
        (days.length ? (
          days.map((d: HistoryDay) => (
            <button
              key={d.day}
              className={`folder ${same(source, { kind: "history", day: d.day }) ? "on" : ""}`}
              onClick={() => openSource({ kind: "history", day: d.day })}
            >
              <span className="folder-icon">◷</span> {dayLabel(d.day)} <span className="count">{d.count}</span>
            </button>
          ))
        ) : (
          <div className="folder-note">Трек попадает сюда, когда прозвучал 45 секунд</div>
        ))}

      <AnalyzeBar />
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={closeMenu} />}
    </aside>
  );
}

function RenameBox({ name, onDone }: { name: string; onDone: (name: string | null) => void }) {
  const [value, setValue] = useState(name);
  const ref = useRef<HTMLInputElement>(null);
  const done = useRef(false);
  useEffect(() => {
    ref.current?.select();
  }, []);
  const finish = (v: string | null) => {
    if (done.current) return;
    done.current = true;
    onDone(v?.trim() || null);
  };
  return (
    <input
      ref={ref}
      className="rename-box"
      autoFocus
      value={value}
      maxLength={120}
      onChange={(e) => setValue(e.target.value)}
      onBlur={() => finish(value)}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") finish(value);
        if (e.key === "Escape") finish(null);
      }}
    />
  );
}

/** Batch analysis: start it for the tracks not analysed yet, or follow it. */
function AnalyzeBar() {
  const progress = useStore((s) => s.analyze);
  const library = useStore((s) => s.library);
  const unanalyzed = useMemo(() => library.tracks.reduce((n, t) => n + (t.analyzed ? 0 : 1), 0), [library]);
  if (progress?.running) {
    const pct = progress.total ? (100 * progress.done) / progress.total : 0;
    return (
      <div className="analyze-bar running" title="Анализ темпа, сетки и тональности">
        <div className="analyze-fill" style={{ width: `${pct}%` }} />
        <span>
          Анализ {progress.done} / {progress.total}
        </span>
        <button className="analyze-stop" title="Остановить" onClick={() => api.analyzeStop()}>
          ×
        </button>
      </div>
    );
  }
  if (!unanalyzed) return null;
  return (
    <button
      className="analyze-bar"
      title="Найти BPM, сетку и тональность треков, которые ещё не анализировались (в фоне)"
      onClick={() => api.analyze().catch(fail)}
    >
      Анализировать {unanalyzed}
    </button>
  );
}
