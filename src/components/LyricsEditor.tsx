import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import { DECK_NAMES, shownDecks, trackPosition, useStore } from "../lib/store";
import { lrcTime, nextRow, outOfOrder, plainText, readLyrics, rowAt, setTime, writeLyrics, type LyricDoc } from "../lib/lyricsEdit";
import type { LyricsInfo } from "../lib/types";

const ORIGIN: Record<LyricsInfo["origin"], string> = {
  file: "Текст из файла рядом с треком",
  zip: "Текст из архива ZIP",
  tag: "Текст из тегов файла",
  none: "У трека пока нет текста",
};

/** A nudge of a line's time, seconds. */
const NUDGE = 0.1;
/** Jumping to a line starts this much before it. */
const LEAD_IN = 2;

function clock(t: number): string {
  const s = Math.max(0, Math.floor(t));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

/**
 * The lyrics of one track: paste the words, then time them line by line
 * while the track plays on a deck. Saved as an .lrc file next to the track,
 * for the video and the singer's screen.
 */
export function LyricsEditor({ path, onClose }: { path: string; onClose: () => void }) {
  const library = useStore((s) => s.library);
  const decks = useStore((s) => s.decks);
  const notify = useStore((s) => s.notify);
  const fourDecks = useStore((s) => s.fourDecks);
  const track = useMemo(() => library.tracks.find((t) => t.path === path), [library, path]);
  const [info, setInfo] = useState<LyricsInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<"text" | "time">("text");
  const [raw, setRaw] = useState("");
  const [doc, setDoc] = useState<LyricDoc>({ head: [], rows: [] });
  const [at, setAt] = useState(0);
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [, setTick] = useState(0);
  const list = useRef<HTMLDivElement>(null);
  const deck = decks.findIndex((d) => d.meta?.path === path);

  useEffect(() => {
    let alive = true;
    api.lyricsGet(path).then(
      (l) => {
        if (!alive) return;
        setInfo(l);
        setRaw(l.text);
        const d = readLyrics(l.text);
        setDoc(d);
        if (d.rows.length) {
          setMode("time");
          setAt(Math.max(0, d.rows.findIndex((r) => r.t == null)));
        }
      },
      (e) => alive && setError(String(e)),
    );
    return () => {
      alive = false;
    };
  }, [path]);

  // The deck's time runs on screen while timing.
  useEffect(() => {
    if (mode !== "time" || deck < 0) return;
    const id = window.setInterval(() => setTick((t) => t + 1), 100);
    return () => window.clearInterval(id);
  }, [mode, deck]);

  // The line to time stays in view.
  useEffect(() => {
    list.current?.querySelector(".ly-row.target")?.scrollIntoView({ block: "nearest" });
  }, [at, mode]);

  const edit = (d: LyricDoc) => {
    setDoc(d);
    setTouched(true);
  };
  const stamp = () => {
    if (deck < 0 || !doc.rows[at]) return;
    const d = setTime(doc, at, trackPosition(deck));
    edit(d);
    setAt(nextRow(d.rows, at));
  };
  const back = () => {
    if (!doc.rows.length) return;
    // The last line timed comes back (the last of all stays where it is).
    const i = at === doc.rows.length - 1 && doc.rows[at].t != null ? at : Math.max(0, at - 1);
    edit(setTime(doc, i, null));
    setAt(i);
  };
  const seekTo = (t: number) => deck >= 0 && api.deck(deck, { type: "seek", value: Math.max(0, t - LEAD_IN) });

  // While timing: Space marks the line, Backspace takes the last mark back,
  // the arrows choose the line (before the app's own keys see them).
  const keys = useRef({ stamp, back, rows: doc.rows.length });
  keys.current = { stamp, back, rows: doc.rows.length };
  useEffect(() => {
    if (mode !== "time") return;
    const key = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT")) return;
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const k = keys.current;
      if (e.code === "Space") {
        if (!e.repeat) k.stamp();
      } else if (e.code === "Backspace") {
        k.back();
      } else if (e.code === "ArrowDown") {
        setAt((i) => Math.min(k.rows - 1, i + 1));
      } else if (e.code === "ArrowUp") {
        setAt((i) => Math.max(0, i - 1));
      } else {
        return;
      }
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [mode]);

  const toText = () => {
    if (mode === "time") setRaw(writeLyrics(doc));
    setMode("text");
  };
  const toTime = () => {
    if (mode === "text") {
      const d = readLyrics(raw);
      setDoc(d);
      setAt(Math.max(0, d.rows.findIndex((r) => r.t == null)));
    }
    setMode("time");
  };
  const text = mode === "text" ? raw : writeLyrics(doc);
  const rows = mode === "text" ? readLyrics(raw).rows : doc.rows;
  const timed = rows.filter((r) => r.t != null).length;
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const file = await api.lyricsSave(path, text);
      notify(`Текст песни сохранён: ${file}`);
      onClose();
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };
  const close = () => !touched && onClose();

  const pos = deck >= 0 ? trackPosition(deck) : 0;
  const playing = deck >= 0 && !!useStore.getState().status?.decks[deck]?.playing;
  const sung = deck >= 0 ? rowAt(doc.rows, pos + 0.05) : -1;
  const wrong = outOfOrder(doc.rows);
  const loaders = shownDecks(fourDecks);

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && close()}>
      <div className="modal wide lyrics-editor" onKeyDown={(e) => e.key === "Escape" && close()}>
        <header>
          <h2>Текст песни</h2>
          <button className="icon-btn" onClick={onClose} title="Закрыть без сохранения">
            ×
          </button>
        </header>
        <div className="tag-file" title={path}>
          {track ? `${track.artist ? `${track.artist} — ` : ""}${track.title}` : path}
        </div>
        <div className="ly-bar">
          <div className="seg">
            <button className={mode === "text" ? "on" : ""} onClick={toText}>
              Слова
            </button>
            <button className={mode === "time" ? "on" : ""} onClick={toTime} disabled={!rows.length} title={rows.length ? "" : "Сначала вставьте слова"}>
              Время
            </button>
          </div>
          <span className="ly-note">
            {info ? ORIGIN[info.origin] : "Читаю…"}
            {rows.length > 0 && ` · строк: ${rows.length}, со временем: ${timed}`}
          </span>
        </div>

        {mode === "text" ? (
          <>
            <textarea
              className="ly-text"
              value={raw}
              spellCheck={false}
              placeholder={"Вставьте слова песни — по строке на строку.\nВремя строк расставляется во вкладке «Время» под музыку."}
              onChange={(e) => {
                setRaw(e.target.value);
                setTouched(true);
              }}
            />
            <small>Можно вставить и готовый LRC: время в квадратных скобках, [01:02.50], сохранится.</small>
          </>
        ) : (
          <>
            <div className="ly-transport">
              {deck >= 0 ? (
                <>
                  <span className="ly-deck">Дека {DECK_NAMES[deck]}</span>
                  <button className="small" onClick={() => api.deck(deck, { type: "togglePlay" })}>
                    {playing ? "❚❚ Пауза" : "▶ Играть"}
                  </button>
                  <button className="small" onClick={() => api.deck(deck, { type: "seek", value: Math.max(0, pos - 5) })} title="На 5 секунд назад">
                    −5 с
                  </button>
                  <span className="ly-clock">{clock(pos)}</span>
                  <span className="spacer" />
                  <button className="small primary" onClick={stamp} title="Строка начинается сейчас (пробел)">
                    Отметить строку · пробел
                  </button>
                  <button className="small" onClick={back} title="Снять последнюю отметку (Backspace)">
                    ↶ Назад
                  </button>
                </>
              ) : (
                <>
                  <span className="ly-deck-none">Чтобы расставить время, загрузите трек на деку:</span>
                  {loaders.map((i) => (
                    <button key={i} className="small" onClick={() => useStore.getState().loadTrack(i, path)}>
                      {DECK_NAMES[i]}
                    </button>
                  ))}
                </>
              )}
            </div>
            <div className="ly-rows" ref={list}>
              {doc.rows.map((r, i) => (
                <div key={i} className={`ly-row ${i === at ? "target" : ""} ${i === sung ? "sung" : ""} ${wrong.has(i) ? "wrong" : ""}`} onClick={() => setAt(i)}>
                  <button
                    className="ly-time"
                    disabled={r.t == null || deck < 0}
                    onClick={(e) => {
                      e.stopPropagation();
                      setAt(i);
                      if (r.t != null) seekTo(r.t);
                    }}
                    title={r.t != null ? "Послушать с этой строки" : "Время ещё не отмечено"}
                  >
                    {r.t != null ? lrcTime(r.t) : "—"}
                  </button>
                  <span className="ly-line">{plainText(r.text) || <i>пауза</i>}</span>
                  {r.t != null && (
                    <span className="ly-nudge">
                      <button className="small" onClick={(e) => (e.stopPropagation(), edit(setTime(doc, i, r.t! - NUDGE)))} title="Раньше на 0,1 с">
                        −
                      </button>
                      <button className="small" onClick={(e) => (e.stopPropagation(), edit(setTime(doc, i, r.t! + NUDGE)))} title="Позже на 0,1 с">
                        +
                      </button>
                    </span>
                  )}
                </div>
              ))}
            </div>
            <small>
              Включите трек и нажимайте пробел в начале каждой строки. Щелчок по времени — послушать с этой строки, ↑/↓ — выбрать строку.
              {wrong.size > 0 && " Красным — строки, отмеченные раньше предыдущей."}
            </small>
          </>
        )}

        {error && <p className="error pre">{error}</p>}
        <footer>
          {info && <span className="hint">Сохранится в {info.file}</span>}
          <button className="small" onClick={onClose} disabled={busy}>
            Отмена
          </button>
          <button className="small primary" onClick={save} disabled={!touched || busy || !text.trim()}>
            {busy ? "Сохраняю…" : "Сохранить"}
          </button>
        </footer>
      </div>
    </div>
  );
}
