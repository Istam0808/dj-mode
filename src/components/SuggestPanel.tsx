import { useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { download, useDownloads } from "../lib/downloads";
import { formatBpm, formatTime, pitchSemitones, shiftedKey } from "../lib/format";
import { DECK_COLORS, DECK_NAMES, live, shownDecks, useStore } from "../lib/store";
import { heardBpm, KEY_MATCH, scoreGrade, shiftLabel } from "../lib/suggest";
import type { DownloadTools, Mood, OnlineTracks, Picks, WebTrack } from "../lib/types";

const fail = (e: unknown) => useStore.getState().notify(String(e));

const MOODS: { id: Mood; label: string; title: string }[] = [
  { id: "keep", label: "≈ Держать", title: "Та же энергия" },
  { id: "up", label: "↗ Поднять", title: "Энергия выше, тональность с подъёмом" },
  { id: "down", label: "↘ Успокоить", title: "Энергия ниже" },
];

const MOOD_KEY = "djmode.suggest.mood";
const WEB_KEY = "djmode.suggest.web";

/** Catalogue answers, had or on the way, by "artist|title". */
const webCache = new Map<string, Promise<OnlineTracks>>();

/** Load onto a deck other than the one mixed from, that is not playing. */
function loadElsewhere(from: number, path: string) {
  const st = useStore.getState();
  const ds = live.status?.decks ?? [];
  const deck = shownDecks(st.fourDecks).find((d) => d !== from && !ds[d]?.playing);
  if (deck === undefined) {
    st.notify("Свободной деки нет — поставьте одну на паузу");
    return;
  }
  st.loadTrack(deck, path);
}

/** Tracks to mix into from a deck's track: from the library (worked out
 * here) and from the open catalogue, with YouTube links and downloads. */
export function SuggestPanel({ deck }: { deck: number }) {
  const fourDecks = useStore((s) => s.fourDecks);
  const decks = useStore((s) => s.decks);
  const library = useStore((s) => s.library);
  const tempo = useStore((s) => s.status?.decks[deck]?.tempo ?? 0);
  const semitones = useStore((s) => pitchSemitones(s.status?.decks[deck]));
  const jobs = useDownloads((s) => s.jobs);
  const [mood, setMood] = useState<Mood>(() => (localStorage.getItem(MOOD_KEY) as Mood) || "keep");
  const [webOn, setWebOn] = useState(() => localStorage.getItem(WEB_KEY) !== "0");
  const [picks, setPicks] = useState<Picks | null>(null);
  const [web, setWeb] = useState<{ key: string; data?: OnlineTracks; error?: string } | null>(null);
  const [tools, setTools] = useState<DownloadTools | null>(null);
  const [sounds, setSounds] = useState(0);
  const [retry, setRetry] = useState(0);

  const info = decks[deck];
  const meta = info?.meta ?? null;
  const path = meta?.path ?? null;
  const bpm = heardBpm(info?.bpm ?? null, tempo);
  const camelot = shiftedKey(info?.camelot, semitones)?.camelot ?? info?.camelot ?? null;
  const onDecks = decks.map((d) => d.meta?.path).filter((p): p is string => !!p);
  const exclude = onDecks.join("\n");
  const targets = shownDecks(fourDecks).filter((d) => d !== deck);

  useEffect(() => {
    api.downloadTools().then(setTools, fail);
    const off = listen("suggest-sound", () => setSounds((n) => n + 1));
    return () => {
      off.then((f) => f());
    };
  }, []);

  // Picks from the library; asked again (a moment later) when the deck,
  // its tempo or key, the mood or the library change.
  useEffect(() => {
    if (!path) {
      setPicks(null);
      return;
    }
    let alive = true;
    const t = setTimeout(() => {
      api.suggestTracks({ path, bpm, camelot }, exclude.split("\n").filter(Boolean), mood).then((p) => alive && setPicks(p), fail);
    }, 200);
    return () => {
      alive = false;
      clearTimeout(t);
    };
  }, [path, bpm, camelot, mood, exclude, library, sounds]);

  // The catalogue: once per song (the answers are kept).
  const webKey = meta && (meta.artist || meta.title) ? `${meta.artist}|${meta.title}` : "";
  useEffect(() => {
    if (!webOn || !webKey || !meta) return;
    let answer = webCache.get(webKey);
    if (!answer) {
      answer = api.suggestOnline(meta.artist, meta.title, info?.bpm ?? null);
      webCache.set(webKey, answer);
      // A failure is not kept: "Ещё раз" asks again.
      answer.catch(() => webCache.delete(webKey));
    }
    setWeb({ key: webKey });
    answer.then(
      (data) => setWeb((w) => (w?.key === webKey ? { key: webKey, data } : w)),
      (e) => setWeb((w) => (w?.key === webKey ? { key: webKey, error: String(e) } : w)),
    );
  }, [webOn, webKey, retry]);

  // A download that finished is in the library now.
  const libraryPaths = useMemo(() => new Set(library.tracks.map((t) => t.path)), [library]);

  const setMoodKept = (m: Mood) => {
    setMood(m);
    localStorage.setItem(MOOD_KEY, m);
  };
  const setWebKept = (on: boolean) => {
    setWebOn(on);
    localStorage.setItem(WEB_KEY, on ? "1" : "0");
  };
  const chooseFolder = async () => {
    const dir = await open({ directory: true, multiple: false, title: "Куда скачивать треки" });
    if (typeof dir === "string") api.downloadFolder(dir).then(setTools, fail);
  };

  const loadButtons = (p: string) =>
    targets.map((d) => (
      <button
        key={d}
        className="load-btn"
        style={{ "--deck": DECK_COLORS[d] } as React.CSSProperties}
        onClick={() => useStore.getState().loadTrack(d, p)}
        title={`Загрузить на деку ${DECK_NAMES[d]}`}
      >
        {DECK_NAMES[d]}
      </button>
    ));

  const webState = (t: WebTrack) => {
    const job = jobs[String(t.id)];
    const have = t.have ?? (job?.state === "done" && job.path ? job.path : null);
    if (have) {
      return (
        <span className="sg-have" title={libraryPaths.has(have) ? have : `${have}\n(ещё не в библиотеке)`}>
          ✓ есть {loadButtons(have)}
        </span>
      );
    }
    if (job?.state === "running") {
      return (
        <span className="sg-progress" title="Скачивается">
          <span className="sg-bar" style={{ "--p": `${job.progress}%` } as React.CSSProperties} />
          {Math.round(job.progress)}%
          <button className="sg-x" title="Остановить" onClick={() => api.downloadCancel(String(t.id)).catch(fail)}>
            ✕
          </button>
        </span>
      );
    }
    return (
      <button
        className="small sg-dl"
        disabled={!tools?.ytdlp}
        title={tools?.ytdlp ? `Скачать с YouTube в «${tools.folder}» и добавить в библиотеку` : "Для скачивания нужна программа yt-dlp"}
        onClick={() => download(t, fail)}
      >
        {job?.state === "error" ? "⟳ Ещё раз" : "⬇ Скачать"}
      </button>
    );
  };

  return (
    <div className="tracks suggest">
      <div className="tracks-bar">
        <span className="tracks-title">Подбор переходов</span>
        <span className="sg-chips" title="От какой деки подбирать">
          {shownDecks(fourDecks).map((d) => (
            <button
              key={d}
              className={`chip ${d === deck ? "on" : ""}`}
              style={{ "--deck": DECK_COLORS[d] } as React.CSSProperties}
              onClick={() => useStore.getState().openSource({ kind: "suggest", deck: d })}
            >
              Дека {DECK_NAMES[d]}
            </button>
          ))}
        </span>
        <span className="sg-chips">
          {MOODS.map((m) => (
            <button key={m.id} className={`chip ${mood === m.id ? "on" : ""}`} title={m.title} onClick={() => setMoodKept(m.id)}>
              {m.label}
            </button>
          ))}
        </span>
      </div>

      {!meta ? (
        <div className="empty">
          <p>На деке {DECK_NAMES[deck]} ничего нет</p>
          <p className="hint">Загрузите трек — здесь появятся те, в которые из него хорошо перейти</p>
        </div>
      ) : (
        <div className="sg-body">
          <div className="sg-ref" style={{ "--deck": DECK_COLORS[deck] } as React.CSSProperties}>
            <span className="sg-deck">{DECK_NAMES[deck]}</span>
            <span className="sg-name">
              <b>{meta.title || meta.path.split(/[\\/]/).pop()}</b>
              {meta.artist && <span>{meta.artist}</span>}
            </span>
            <span className="sg-stat" title="Темп, который сейчас звучит">
              {bpm ? `${formatBpm(bpm)} BPM` : "BPM —"}
            </span>
            <span className="sg-stat" title="Тональность, которая сейчас звучит">
              {camelot ?? "тон —"}
            </span>
            {picks?.energy != null && (
              <span className="sg-stat" title="Энергия трека, 1–10: громкость, плотность ударов, бас">
                энергия {Math.round(picks.energy)}
              </span>
            )}
          </div>

          <div className="sg-head">
            <span>Из вашей библиотеки</span>
            <span className="hint">темп, тональность, энергия, звук, жанр и что вы уже сводили после этого трека</span>
          </div>
          {!picks ? (
            <p className="hint sg-pad">Подбираю…</p>
          ) : picks.picks.length === 0 ? (
            <p className="hint sg-pad">В библиотеке пока нечего предложить</p>
          ) : (
            <div className="sg-list">
              {picks.picks.map((p) => {
                const t = p.track;
                return (
                  <div
                    key={t.path}
                    className="sg-row"
                    onDoubleClick={() => loadElsewhere(deck, t.path)}
                    title={`${t.path}\nДвойной щелчок — на свободную деку`}
                  >
                    <span className={`sg-score ${scoreGrade(p.score)}`} title="Насколько подходит, из 100">
                      {p.score}
                    </span>
                    <span className="sg-name">
                      <b>{t.title}</b>
                      <span>{t.artist}</span>
                    </span>
                    <span className="sg-num" title={p.shift != null ? `Подстроить темп: ${shiftLabel(p.shift)}` : ""}>
                      {t.bpm ? formatBpm(t.bpm) : ""}
                      <small>{shiftLabel(p.shift)}</small>
                    </span>
                    <span className={`sg-num ${p.key ? "match" : ""}`} title={p.key ? KEY_MATCH[p.key] : ""}>
                      {t.camelot ?? t.key ?? ""}
                    </span>
                    <span className="sg-num" title="Энергия, 1–10">
                      {p.energy != null ? Math.round(p.energy) : ""}
                    </span>
                    <span className="sg-why">
                      {p.why.slice(0, 3).map((w) => (
                        <span key={w} className="sg-tag">
                          {w}
                        </span>
                      ))}
                      {p.warn.map((w) => (
                        <span key={w} className="sg-tag warn">
                          {w}
                        </span>
                      ))}
                    </span>
                    <span className="c-load">{loadButtons(t.path)}</span>
                  </div>
                );
              })}
            </div>
          )}

          <div className="sg-head">
            <span>В интернете</span>
            <label className="sg-check" title="Спрашивать открытый каталог Deezer о похожих треках: туда уходят артист и название">
              <input type="checkbox" checked={webOn} onChange={(e) => setWebKept(e.target.checked)} />
              искать похожие
            </label>
            {web?.data && <span className="hint">похожие на {web.data.artist}, ближе по темпу — выше</span>}
          </div>
          {webOn && tools && !tools.ytdlp && (
            <div className="sg-note">
              Чтобы скачивать, нужна бесплатная программа yt-dlp: на Mac <code>brew install yt-dlp</code>, на Windows{" "}
              <code>winget install yt-dlp</code>.{" "}
              <button className="small" onClick={() => api.downloadTools().then(setTools, fail)}>
                Проверить снова
              </button>
            </div>
          )}
          {!webOn ? (
            <p className="hint sg-pad">Выключено: в интернет ничего не уходит</p>
          ) : !webKey ? (
            <p className="hint sg-pad">У трека нет ни артиста, ни названия — искать нечего</p>
          ) : web?.error ? (
            <p className="hint warn sg-pad">
              {web.error}{" "}
              <button
                className="small"
                onClick={() => setRetry((n) => n + 1)}
              >
                Ещё раз
              </button>
            </p>
          ) : !web?.data ? (
            <p className="hint sg-pad">Спрашиваю каталог…</p>
          ) : (
            <div className="sg-list">
              {web.data.tracks.map((t) => (
                <div key={t.id} className="sg-row web">
                  {t.cover ? <img className="sg-cover" src={t.cover} alt="" loading="lazy" /> : <span className="sg-cover" />}
                  <span className="sg-name">
                    <b>{t.title}</b>
                    <span>
                      {t.artist}
                      {t.duration ? ` · ${formatTime(t.duration)}` : ""}
                    </span>
                  </span>
                  <span className="sg-num" title={t.shift != null ? `Подстроить темп: ${shiftLabel(t.shift)}` : "Каталог не знает темп"}>
                    {t.bpm ? formatBpm(t.bpm) : "—"}
                    <small>{shiftLabel(t.shift)}</small>
                  </span>
                  <span className="sg-links">
                    <button className="small sg-yt" title={`Открыть поиск на YouTube:\n${t.youtube}`} onClick={() => api.openLink(t.youtube).catch(fail)}>
                      ▶ YouTube
                    </button>
                    {webState(t)}
                  </span>
                </div>
              ))}
            </div>
          )}
          {webOn && tools?.ytdlp && (
            <div className="sg-foot">
              Скачанное попадает в <span className="sg-path">{tools.folder}</span>
              <button className="small" onClick={chooseFolder}>
                Изменить…
              </button>
              <span className="hint">Скачивайте только то, на что у вас есть права</span>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
