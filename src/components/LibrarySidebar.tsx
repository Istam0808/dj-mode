import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ask, open, save } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { folderName } from "../lib/format";
import { useStore, type Source } from "../lib/store";
import type { HistoryDay, ListView } from "../lib/types";
import { decades, genres, parseRule, SMART, EMPTY_RULE } from "../lib/filters";
import { ContextMenu, type MenuItem } from "./ContextMenu";
import { FilterEditor, newFilterDraft, type FilterDraft } from "./FilterEditor";
import { ImportDialog } from "./ImportDialog";
import { useNeural } from "../lib/neural";
import { prepareAt, prepareText } from "../lib/neuralInfo";
import { usePicks } from "../lib/picks";
import { openPodcast, usePodcast } from "../lib/podcast";
import { useRequests } from "../lib/requests";

function same(a: Source, b: Source): boolean {
  if (a.kind !== b.kind) return false;
  switch (a.kind) {
    case "folder":
      return a.path === (b as typeof a).path;
    case "list":
      return a.id === (b as typeof a).id;
    case "history":
      return a.day === (b as typeof a).day;
    case "smart":
      return a.id === (b as typeof a).id;
    case "filter":
      return a.id === (b as typeof a).id;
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

/** Opens the podcast window; how far the episode being added is. */
function PodcastRow() {
  const adding = usePodcast((s) => (s.adding == null ? null : Math.floor(s.adding * 100)));
  return (
    <button data-podcast className="folder list-item podcast" onClick={openPodcast} title="Записи миксов как выпуски подкаста: папка с feed.xml для вашего хостинга">
      <span className="folder-icon">◉</span>
      <span className="list-name">Подкаст</span>
      {adding != null && <span className="count">{adding} %</span>}
    </button>
  );
}

/** What the guests ask for: how many are not read, and whether they can. */
function RequestsRow() {
  const on = useStore((s) => s.source.kind === "requests");
  const openSource = useStore((s) => s.openSource);
  const open = useRequests((s) => !!s.view?.listening);
  const unread = useRequests((s) => s.view?.unread ?? 0);
  return (
    <button
      className={`folder list-item requests ${on ? "on" : ""}`}
      onClick={() => openSource({ kind: "requests" })}
      title={`Заявки гостей: песни и сообщения с телефонов в той же сети Wi-Fi${unread ? `\nНепрочитанных: ${unread}` : ""}`}
    >
      <span className="folder-icon">✉</span>
      <span className="list-name">Заявки</span>
      {open && <span className="live-dot" title="Заявки принимаются" />}
      <span className={`count ${unread ? "unread" : ""}`}>{unread || ""}</span>
    </button>
  );
}

/** Folders, playlists, the Sidelist and the history: what the browser lists. */
export function LibrarySidebar() {
  const library = useStore((s) => s.library);
  const source = useStore((s) => s.source);
  const lists = useStore((s) => s.lists);
  const automixOn = useStore((s) => !!s.automix?.on);
  const karaoke = useStore((s) => s.karaoke);
  const days = useStore((s) => s.historyDays);
  const scanning = useStore((s) => s.scanning);
  const dragging = useStore((s) => s.drag != null);
  const openSource = useStore((s) => s.openSource);
  const picksLead = usePicks((s) => s.lead);
  const picksSearching = usePicks((s) => s.lead != null && !!s.online[s.lead]?.loading);
  const picksCount = usePicks((s) => {
    const web = s.lead != null ? (s.online[s.lead]?.data?.tracks.length ?? 0) : 0;
    if (!s.localCount && !web) return null;
    return web ? `${s.localCount} · ${web}` : String(s.localCount);
  });
  const [editing, setEditing] = useState<number | null>(null);
  const [importing, setImporting] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [smartOpen, setSmartOpen] = useState(true);
  const [group, setGroup] = useState<"genre" | "decade" | null>(null);
  const [draft, setDraft] = useState<FilterDraft | null>(null);
  const genreList = useMemo(() => genres(library.tracks), [library]);
  const decadeList = useMemo(() => decades(library.tracks), [library]);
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

  const filterMenu = (e: React.MouseEvent, l: ListView) => {
    e.preventDefault();
    setMenu({
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: "Изменить условия…", onClick: () => setDraft({ id: l.id, name: l.name, rule: parseRule(l.rule) ?? structuredClone(EMPTY_RULE) }) },
        { label: "Переименовать", onClick: () => setEditing(l.id) },
        {
          label: "Удалить фильтр",
          separator: true,
          danger: true,
          onClick: async () => {
            if (await ask(`Удалить фильтр «${l.name}»? Треки останутся в библиотеке.`, { title: "Удалить фильтр", kind: "warning" })) {
              api.listDelete(l.id).catch(fail);
            }
          },
        },
      ],
    });
  };

  const listMenu = (e: React.MouseEvent, l: ListView) => {
    e.preventDefault();
    // The Sidelist and the Automix queue cannot be renamed or deleted.
    const side = l.kind === "sidelist" || l.kind === "automix";
    const auto = useStore.getState().lists.find((x) => x.kind === "automix");
    const items: MenuItem[] = [
      ...(l.kind === "automix"
        ? [
            {
              label: useStore.getState().automix?.on ? "Остановить Automix" : "Запустить Automix",
              disabled: !l.count && !useStore.getState().automix?.on,
              onClick: () => (useStore.getState().automix?.on ? api.automixStop() : api.automixStart()).catch(fail),
            },
          ]
        : l.kind === "sidelist"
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
      ...(l.kind !== "automix" && auto
        ? [
            {
              label: "Отправить в Automix",
              disabled: !l.count,
              onClick: async () => {
                const paths = await api.listPaths(l.id).catch(fail);
                if (!paths) return;
                const n = await api.automixAdd(paths, false).catch(fail);
                if (typeof n === "number") useStore.getState().notify(n ? `Automix: +${n}` : "Уже в Automix");
              },
            },
          ]
        : []),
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

  const listButton = (l: ListView) =>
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
        onDoubleClick={() => l.kind === "playlist" && setEditing(l.id)}
        onContextMenu={(e) => listMenu(e, l)}
        title={
          l.kind === "sidelist"
            ? "Треки на потом. Сюда попадают и загруженные, но не сыгранные"
            : l.kind === "automix"
              ? "Очередь Automix: играет сверху вниз, сыгранные уходят из очереди"
              : l.name
        }
      >
        <span className="folder-icon">{l.kind === "sidelist" ? "◧" : l.kind === "automix" ? "⇄" : "≡"}</span>
        <span className="list-name">{l.name}</span>
        {l.kind === "automix" && automixOn && <span className="live-dot" title="Automix играет" />}
        <span className="count">{l.count || ""}</span>
      </button>
    );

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
        <button className="small" onClick={() => setImporting(true)} title="Плейлисты и метки из iTunes, Rekordbox, Traktor, Serato">
          Импорт…
        </button>
        <button
          className="small"
          onClick={() => useStore.setState({ linkCard: { url: null, deck: null } })}
          title="Скачать трек по ссылке (YouTube, SoundCloud, Bandcamp и другие сайты) через yt-dlp и поставить на деку"
        >
          + Ссылка
        </button>
        <button className="small" onClick={() => api.rescan()} title="Пересканировать все папки" disabled={!library.folders.length}>
          ⟳
        </button>
      </div>
      {scanning && <div className="scanning">Сканирую {folderName(scanning)}…</div>}

      <button
        className={`folder list-item suggest ${source.kind === "suggest" ? "on" : ""}`}
        onClick={() => openSource({ kind: "suggest", deck: source.kind === "suggest" ? source.deck : (picksLead ?? 0) })}
        title="Что поставить следующим: подходящие треки из библиотеки и похожие из интернета"
      >
        <span className="folder-icon">⇄</span>
        <span className="list-name">Подбор переходов</span>
        {picksSearching && <span className="sg-pulse" title="Ищу похожие в интернете…" />}
        {picksCount && (
          <span className="list-count" title={`К треку на деке: ${picksCount.replace(" · ", " в библиотеке, ")}${picksCount.includes("·") ? " в интернете" : " в библиотеке"}`}>
            {picksCount}
          </span>
        )}
      </button>

      <div className="side-head">
        <span>Плейлисты</span>
        <button className="side-add" title="Новый плейлист" onClick={newList}>
          +
        </button>
      </div>
      {lists.filter((l) => l.kind === "automix" || l.kind === "sidelist").map(listButton)}
      <button
        data-karaoke
        className={`folder list-item karaoke ${source.kind === "karaoke" ? "on" : ""}`}
        onClick={() => openSource({ kind: "karaoke" })}
        title="Очередь певцов: имя, песня, тональность"
      >
        <span className="folder-icon">♪</span>
        <span className="list-name">Караоке</span>
        {karaoke?.now && !karaoke.now.starting && <span className="live-dot" title="Сейчас поёт певец" />}
        <span className="count">{karaoke?.queue.length || ""}</span>
      </button>
      <RequestsRow />
      {lists.filter((l) => l.kind === "playlist").map(listButton)}

      <div className="side-head">
        <button className="side-toggle" onClick={() => setSmartOpen(!smartOpen)}>
          {smartOpen ? "▾" : "▸"} Умные папки
        </button>
        <button className="side-add" title="Новый фильтр" onClick={() => setDraft(newFilterDraft())}>
          +
        </button>
      </div>
      {smartOpen && (
        <>
          {SMART.map((f) => (
            <button
              key={f.id}
              className={`folder ${same(source, { kind: "smart", id: f.id }) ? "on" : ""}`}
              title={f.title}
              onClick={() => openSource({ kind: "smart", id: f.id })}
            >
              <span className="folder-icon">✦</span> <span className="list-name">{f.label}</span>
            </button>
          ))}
          {(
            [
              ["genre", "Жанры", genreList.map((g) => ({ id: `genre:${g.name}`, label: g.name, count: g.count }))],
              ["decade", "Десятилетия", decadeList.map((d) => ({ id: `decade:${d.decade}`, label: `${d.decade}-е`, count: d.count }))],
            ] as const
          ).map(([key, label, items]) => (
            <div key={key} className="side-group">
              <button className="folder" disabled={!items.length} onClick={() => setGroup(group === key ? null : key)}>
                <span className="folder-icon">{group === key ? "▾" : "▸"}</span> <span className="list-name">{label}</span>
                <span className="count">{items.length || ""}</span>
              </button>
              {group === key &&
                items.map((it) => (
                  <button
                    key={it.id}
                    className={`folder sub ${same(source, { kind: "smart", id: it.id }) ? "on" : ""}`}
                    onClick={() => openSource({ kind: "smart", id: it.id })}
                  >
                    <span className="list-name">{it.label}</span>
                    <span className="count">{it.count}</span>
                  </button>
                ))}
            </div>
          ))}
          {lists
            .filter((l) => l.kind === "filter")
            .map((l) =>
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
                  className={`folder list-item filter ${same(source, { kind: "filter", id: l.id }) ? "on" : ""}`}
                  onClick={() => openSource({ kind: "filter", id: l.id })}
                  onDoubleClick={() => setDraft({ id: l.id, name: l.name, rule: parseRule(l.rule) ?? structuredClone(EMPTY_RULE) })}
                  onContextMenu={(e) => filterMenu(e, l)}
                  title={`${l.name}\nДвойной клик — изменить условия`}
                >
                  <span className="folder-icon">⚲</span>
                  <span className="list-name">{l.name}</span>
                </button>
              ),
            )}
        </>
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
      <PodcastRow />

      <div className="folder-jobs">
        <AnalyzeBar />
        <VocalBar />
      </div>
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={closeMenu} />}
      {importing && <ImportDialog onClose={() => setImporting(false)} />}
      {draft && (
        <FilterEditor
          draft={draft}
          onClose={(id) => {
            setDraft(null);
            if (id != null) openSource({ kind: "filter", id });
          }}
        />
      )}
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

/** Clean voices being made ahead, from the menu of the tracks. */
function VocalBar() {
  const p = useNeural((s) => s.status?.prepare ?? null);
  if (!p) return null;
  return (
    <div className="analyze-bar running" title={prepareText(p)}>
      <div className="analyze-fill" style={{ width: `${p.total ? (100 * p.done) / p.total : 0}%` }} />
      <span>
        Вокал {prepareAt(p)} / {p.total}
      </span>
      <button className="analyze-stop" title="Остановить" onClick={() => api.neuralPrepareStop().catch(fail)}>
        ×
      </button>
    </div>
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
