import { useMemo, useState } from "react";
import { api } from "../lib/api";
import { formatBpm, tracksLabel } from "../lib/format";
import { useStore } from "../lib/store";
import type { LibraryTrack, TagEdit } from "../lib/types";
import { HOT_CUE_COLORS } from "./waveDraw";

type Field = keyof TagEdit;

const FIELDS: { id: Field; label: string; hint?: string; wide?: boolean }[] = [
  { id: "title", label: "Название", wide: true },
  { id: "artist", label: "Исполнитель", wide: true },
  { id: "album", label: "Альбом" },
  { id: "genre", label: "Жанр" },
  { id: "year", label: "Год" },
  { id: "bpm", label: "BPM", hint: "станет сеткой" },
  { id: "key", label: "Тональность", hint: "Am, F#m или 8A; пусто — по анализу", wide: true },
  { id: "comment", label: "Комментарий", wide: true },
];

/** What a field shows for one track. */
function valueOf(t: LibraryTrack, f: Field): string {
  switch (f) {
    case "year":
      return t.year ? String(t.year) : "";
    case "bpm":
      return t.bpm ? formatBpm(t.bpm) : "";
    case "key":
      return t.key ?? "";
    default:
      return t[f] ?? "";
  }
}

/** Edit tags of one track or many at once; only the fields touched change. */
export function TagEditor({ paths, onClose }: { paths: string[]; onClose: () => void }) {
  const library = useStore((s) => s.library);
  const notify = useStore((s) => s.notify);
  const tracks = useMemo(() => {
    const byPath = new Map(library.tracks.map((t) => [t.path, t]));
    return paths.map((p) => byPath.get(p)).filter((t): t is LibraryTrack => !!t);
  }, [library, paths]);

  // A field all tracks agree on starts with that value; otherwise it is empty
  // and marked as mixed.
  const common = useMemo(() => {
    const out = {} as Record<Field, string | null>;
    for (const f of FIELDS) {
      const vals = new Set(tracks.map((t) => valueOf(t, f.id)));
      out[f.id] = vals.size === 1 ? [...vals][0] : null;
    }
    return out;
  }, [tracks]);
  const commonRating = new Set(tracks.map((t) => t.rating)).size === 1 ? (tracks[0]?.rating ?? 0) : null;
  const commonColor = new Set(tracks.map((t) => t.color ?? "")).size === 1 ? (tracks[0]?.color ?? "") : null;

  const [values, setValues] = useState<Partial<Record<Field, string>>>({});
  const [fromName, setFromName] = useState(false);
  const [rating, setRating] = useState<number | null>(null);
  const [color, setColor] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const shown = (f: Field) => values[f] ?? common[f] ?? "";
  const touched = Object.keys(values).length > 0 || fromName || rating != null || color != null;
  const many = paths.length > 1;

  const save = async () => {
    const edit: TagEdit = {};
    for (const [f, v] of Object.entries(values) as [Field, string][]) {
      if (fromName && (f === "title" || f === "artist")) continue;
      // A mixed field left empty stays as each file has it.
      if (common[f] == null ? v.trim() !== "" : v !== common[f]) edit[f] = v;
    }
    setBusy(true);
    setError(null);
    try {
      const r = await api.tagsWrite(paths, edit, fromName, rating ?? undefined, color ?? undefined);
      if (r.failed.length) {
        setError(`Не записано (${r.failed.length}):\n${r.failed.slice(0, 4).join("\n")}${r.failed.length > 4 ? "\n…" : ""}`);
        if (r.written) notify(`Теги записаны: ${r.written}`);
      } else {
        notify(many ? `Теги записаны: ${r.written}` : "Теги записаны");
        onClose();
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && !busy && onClose()}>
      <div className="modal wide tag-editor" onKeyDown={(e) => e.key === "Escape" && !busy && onClose()}>
        <header>
          <h2>{many ? `Теги: ${tracksLabel(paths.length)}` : "Теги"}</h2>
          <button className="icon-btn" onClick={onClose} disabled={busy}>
            ×
          </button>
        </header>
        {!many && <div className="tag-file" title={paths[0]}>{paths[0]}</div>}
        {tracks.length < paths.length && (
          <small>Не в библиотеке: {paths.length - tracks.length}. Теги в файлах всё равно запишутся.</small>
        )}

        <div className="tag-grid">
          {FIELDS.map((f) => {
            const locked = fromName && (f.id === "title" || f.id === "artist");
            return (
              <label key={f.id} className={f.wide ? "wide" : ""}>
                <span>
                  {f.label}
                  {f.hint && <em> — {f.hint}</em>}
                </span>
                <input
                  className={`text-input ${values[f.id] != null ? "changed" : ""}`}
                  value={locked ? "" : shown(f.id)}
                  disabled={locked || busy}
                  placeholder={locked ? "из имени файла" : common[f.id] == null ? "разные — не менять" : ""}
                  inputMode={f.id === "year" || f.id === "bpm" ? "decimal" : undefined}
                  maxLength={f.id === "comment" ? 1000 : 300}
                  onChange={(e) => setValues({ ...values, [f.id]: e.target.value })}
                  autoFocus={f.id === (many ? "genre" : "title")}
                />
              </label>
            );
          })}
        </div>

        <label className="check">
          <input type="checkbox" checked={fromName} onChange={(e) => setFromName(e.target.checked)} disabled={busy} />
          Исполнитель и название — из имени файла («Исполнитель - Название»)
        </label>

        <div className="tag-row">
          <span className="tag-label">Рейтинг</span>
          <div className="stars">
            {[1, 2, 3, 4, 5].map((n) => (
              <button
                key={n}
                className={(rating ?? commonRating ?? 0) >= n ? "on" : ""}
                title={`${n} из 5`}
                onClick={() => setRating((rating ?? commonRating) === n ? 0 : n)}
              >
                ★
              </button>
            ))}
          </div>
          {rating == null && commonRating == null && <small>разные</small>}
          <span className="tag-label">Цвет</span>
          <div className="swatches">
            <button className={`swatch none ${(color ?? commonColor) === "" ? "on" : ""}`} title="Без цвета" onClick={() => setColor("")} />
            {HOT_CUE_COLORS.map((c) => (
              <button
                key={c}
                className={`swatch ${(color ?? commonColor) === c ? "on" : ""}`}
                style={{ background: c }}
                onClick={() => setColor(c)}
              />
            ))}
          </div>
        </div>
        <small>Рейтинг и цвет хранятся в библиотеке, остальное записывается в файлы.</small>

        {error && <p className="error pre">{error}</p>}
        <footer>
          <button className="small" onClick={onClose} disabled={busy}>
            {error ? "Закрыть" : "Отмена"}
          </button>
          <button className="small primary" onClick={save} disabled={!touched || busy}>
            {busy ? "Записываю…" : "Записать"}
          </button>
        </footer>
      </div>
    </div>
  );
}
