import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { plural, tracksLabel } from "../lib/format";
import { useStore } from "../lib/store";
import type { ImportFound, ImportPreview, ImportSource } from "../lib/types";

const SOURCES: { id: ImportSource; name: string; what: string; hint: string }[] = [
  {
    id: "itunes",
    name: "iTunes / Музыка",
    what: "плейлисты, оценки, комментарии",
    hint: "Файл Library.xml. В «Музыке»: Файл → Медиатека → Экспортировать медиатеку…",
  },
  {
    id: "rekordbox",
    name: "Rekordbox",
    what: "плейлисты, оценки, цвета, метки, петли, сетка",
    hint: "XML-экспорт коллекции (меню «Файл» в Rekordbox).",
  },
  {
    id: "traktor",
    name: "Traktor",
    what: "плейлисты, оценки, комментарии, метки, петли, сетка",
    hint: "collection.nml в Документах → Native Instruments → Traktor…",
  },
  {
    id: "serato",
    name: "Serato",
    what: "крейты, цвета, метки, петли, сетка",
    hint: "Папка _Serato_/Subcrates в «Музыке» или на флешке, либо один файл .crate. Метки, петли и сетку Serato хранит в тегах самих файлов — они читаются при импорте.",
  },
];

/// Import playlists and track data from another DJ app.
export function ImportDialog({ onClose }: { onClose: () => void }) {
  const [found, setFound] = useState<ImportFound[]>([]);
  const [source, setSource] = useState<ImportSource>("rekordbox");
  const [path, setPath] = useState<string | null>(null);
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [whole, setWhole] = useState(true);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api.importSources().then((f) => {
      setFound(f);
      if (f.length) {
        setSource(f[0].source);
        setPath(f[0].path);
      }
    }, console.warn);
  }, []);

  useEffect(() => {
    setPreview(null);
    setError(null);
    if (!path) return;
    let live = true;
    api.importPreview(source, path).then(
      (p) => live && setPreview(p),
      (e) => live && setError(String(e)),
    );
    return () => {
      live = false;
    };
  }, [source, path]);

  const pick = (id: ImportSource) => {
    setSource(id);
    setPath(found.find((f) => f.source === id)?.path ?? null);
  };

  const choose = async () => {
    const title = `Библиотека ${SOURCES.find((s) => s.id === source)?.name}`;
    const file =
      source === "serato"
        ? await open({ directory: true, multiple: false, title: `${title}: папка Subcrates` })
        : await open({ multiple: false, title, filters: [{ name: title, extensions: [source === "traktor" ? "nml" : "xml"] }] });
    if (typeof file === "string") setPath(file);
  };

  const run = async () => {
    if (!path || busy) return;
    setBusy(true);
    try {
      const r = await api.importLibrary(source, path, whole && source !== "serato");
      const parts = [`${r.lists} ${plural(r.lists, "плейлист", "плейлиста", "плейлистов")}`];
      if (r.added) parts.push(`новых в библиотеке: ${tracksLabel(r.added)}`);
      if (r.tagged) parts.push(`оценки и комментарии: ${r.tagged}`);
      if (r.points) parts.push(`метки и сетка: ${r.points}`);
      if (r.missing) parts.push(`нет на компьютере: ${r.missing}`);
      useStore.getState().notify(`Импорт: ${parts.join(", ")}`);
      onClose();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  const info = SOURCES.find((s) => s.id === source)!;
  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && !busy && onClose()}>
      <div className="modal wide import-dialog" onKeyDown={(e) => e.key === "Escape" && !busy && onClose()}>
        <header>
          <h2>Импорт из другой программы</h2>
          <button className="icon-btn" onClick={onClose} disabled={busy}>
            ×
          </button>
        </header>

        <div className="import-sources" role="radiogroup">
          {SOURCES.map((s) => (
            <button
              key={s.id}
              role="radio"
              aria-checked={source === s.id}
              className={`import-source${source === s.id ? " on" : ""}`}
              onClick={() => pick(s.id)}
              disabled={busy}
            >
              <b>{s.name}</b>
              <span>{s.what}</span>
              {found.some((f) => f.source === s.id) && <i>найдена</i>}
            </button>
          ))}
        </div>

        <div className="folder-pick">
          <span className="import-path" title={path ?? undefined}>
            <bdi>{path ?? "Файл не выбран"}</bdi>
          </span>
          <button className="small" onClick={choose} disabled={busy}>
            Выбрать…
          </button>
        </div>
        <small>{info.hint}</small>

        {error && <div className="import-error">{error}</div>}
        {preview && (
          <div className="import-preview">
            {preview.tracks > 0 && <span>В коллекции: {tracksLabel(preview.tracks)}</span>}
            <span>
              {source === "serato" ? "Крейтов" : "Плейлистов"}: {preview.lists}
            </span>
            <span>Файлов на этом компьютере: {preview.found}</span>
            {preview.missing > 0 && <span className="import-missing">не найдено: {preview.missing}</span>}
          </div>
        )}
        {preview && preview.tracks > 0 && (
          <label className="check">
            <input type="checkbox" checked={whole} onChange={(e) => setWhole(e.target.checked)} disabled={busy} />
            Добавить в библиотеку всю коллекцию, а не только треки из плейлистов
          </label>
        )}
        <small>
          Плейлисты появятся с приставкой «{info.name.split(" ")[0]} ·», повторный импорт обновит их. Оценки, комментарии и цвета
          заполнят только пустые поля, метки и сетка — только у треков без своих точек. Файлы с музыкой не меняются.
        </small>

        <footer>
          <span className="filter-found">{busy ? "Импортирую…" : ""}</span>
          <button className="small" onClick={onClose} disabled={busy}>
            Отмена
          </button>
          <button className="small primary" onClick={run} disabled={!preview || busy || preview.found === 0}>
            Импортировать
          </button>
        </footer>
      </div>
    </div>
  );
}
