import { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../lib/api";
import { DECK_NAMES, useStore } from "../lib/store";
import { findSongs, keyLabel, songOf } from "../lib/karaoke";
import type { CensorSettings, KaraokeEntry, LibraryTrack } from "../lib/types";
import { useVideo } from "../video/feed";

const fail = (e: unknown) => useStore.getState().notify(String(e));

/** The furthest a song's key moves for a singer, semitones (as the app keeps it). */
const KEY_RANGE = 6;

function timeOf(at: number): string {
  const d = new Date(at * 1000);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

/** The singers' queue: who sings next, in which key, and who has sung. */
export function KaraokePanel() {
  const k = useStore((s) => s.karaoke);
  const library = useStore((s) => s.library);
  const [showSung, setShowSung] = useState(false);
  const [showCensor, setShowCensor] = useState(false);
  const censor = useCensor();
  const singerOpen = useVideo((s) => s.singerOpen);
  const byPath = useMemo(() => new Map(library.tracks.map((t) => [t.path, t])), [library]);
  const sungBy = useMemo(() => {
    const m = new Map<string, number>();
    for (const s of k?.sung ?? []) if (s.singer) m.set(s.singer, (m.get(s.singer) ?? 0) + 1);
    return m;
  }, [k]);
  if (!k) return <div className="tracks karaoke" />;
  const { queue, now, sung, settings } = k;
  const next = queue[0];
  const nowSong = now && songOf(now.entry.path, byPath);

  return (
    <div className="tracks karaoke">
      <div className="tracks-bar">
        <span className="tracks-title">Караоке</span>
        <span className="tracks-count">{queue.length ? `в очереди: ${queue.length}` : "очередь пуста"}</span>
      </div>
      <div className="automix-bar karaoke-bar">
        <button
          className={`small ${next ? "on" : ""}`}
          disabled={!next || !!now?.starting}
          onClick={() => api.karaokeSing(null).catch(fail)}
          title="Взять первую песню из очереди: загрузить на свободную деку A или B и плавно перейти на неё"
        >
          ▶ Следующий певец{next ? `: ${next.singer || "без имени"}` : ""}
        </button>
        <button className="small" disabled={!now} onClick={() => api.karaokeSkip().catch(fail)} title="Остановить песню сейчас">
          ■ Закончить песню
        </button>
        <label className="check" title="Когда песня кончилась, Automix играет свою очередь до следующего певца">
          <input type="checkbox" checked={settings.background} onChange={(e) => api.karaokeSettings({ ...settings, background: e.target.checked }).catch(fail)} />
          Фоновая музыка из Automix
        </label>
        <button
          className={`small ${singerOpen ? "on" : ""}`}
          onClick={() => api.videoWindow(!singerOpen, "singer").catch(fail)}
          title="Второе окно только с текстом песни — для монитора перед певцом; между песнями в нём видно, кто поёт следующим"
        >
          🎤 Экран певца
        </button>
        <button
          className={`small ${censor?.on && censor.words.length ? "on" : ""} ${showCensor ? "open" : ""}`}
          onClick={() => setShowCensor(!showCensor)}
          title="Запретные слова: звёздочками на экранах и тишина вместо них в звуке"
        >
          ✱ Цензура{censor?.on && censor.words.length ? ` · ${censor.words.length}` : ""}
        </button>
        <span className={`automix-status ${now ? "on" : ""}`}>
          {now && nowSong
            ? `${now.starting ? "Начинается" : "Поёт"}: ${now.entry.singer || "без имени"} — ${nowSong.title}${now.deck != null ? ` · дека ${DECK_NAMES[now.deck]}` : ""}${now.entry.key ? ` · тон ${keyLabel(now.entry.key)}` : ""}`
            : "Сейчас никто не поёт"}
        </span>
      </div>
      {showCensor && censor && <CensorBox settings={censor} />}
      <AddSong tracks={library.tracks} byPath={byPath} />
      <div className="karaoke-list">
        {queue.length === 0 ? (
          <div className="empty">
            <p className="hint">Впишите имя певца и найдите песню выше — или выберите «В караоке» в меню трека, или перетащите трек на «Караоке» слева</p>
          </div>
        ) : (
          queue.map((e, i) => <Row key={e.id} entry={e} index={i} queue={queue} sung={sungBy.get(e.singer) ?? 0} starting={!!now?.starting} />)
        )}
      </div>
      {sung.length > 0 && (
        <div className={`karaoke-sung ${showSung ? "open" : ""}`}>
          <div className="side-head">
            <button className="side-toggle" onClick={() => setShowSung(!showSung)} title="Кто что спел за последние 12 часов">
              {showSung ? "▾" : "▸"} Уже спели · {sung.length}
            </button>
          </div>
          {showSung && sung.slice(0, 50).map((s, i) => {
            const song = songOf(s.path, byPath);
            return (
              <div key={`${s.at}-${i}`} className="sung-row">
                <span className="sung-time">{timeOf(s.at)}</span>
                <span className="sung-singer">{s.singer || "без имени"}</span>
                <span className="sung-song">
                  {song.title}
                  {song.artist && <span className="dim"> — {song.artist}</span>}
                </span>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

/** The censoring settings, kept up to date (a controller may switch it). */
function useCensor(): CensorSettings | null {
  const [s, setS] = useState<CensorSettings | null>(null);
  useEffect(() => {
    api.censorGet().then(setS, fail);
    const off = listen<CensorSettings>("censor-settings", (e) => setS(e.payload));
    return () => {
      off.then((f) => f());
    };
  }, []);
  return s;
}

const MATCHING: { value: CensorSettings["matching"]; label: string; hint: string }[] = [
  { value: "start", label: "Начало слова", hint: "слово и его формы: «блин» скроет и «блины»" },
  { value: "word", label: "Слово целиком", hint: "только точно такое слово" },
  { value: "part", label: "Часть слова", hint: "где угодно внутри слова" },
];

const SOUND: { value: CensorSettings["sound"]; label: string; hint: string }[] = [
  { value: "voice", label: "Убрать голос", hint: "Без голоса только эти слова; если трек не разделён на стемы — тишина" },
  { value: "mute", label: "Тишина", hint: "Весь трек замолкает на эти слова" },
  { value: "off", label: "Не трогать", hint: "Звук как есть, только звёздочки" },
];

/** Which words, how they match, and what happens on screen and in the sound. */
function CensorBox({ settings }: { settings: CensorSettings }) {
  const [text, setText] = useState(settings.words.join(", "));
  const saved = settings.words.join(", ");
  useEffect(() => setText(saved), [saved]);
  // Every save takes the words as typed: a click on a switch right after
  // typing must not bring back the old list.
  const save = (s: CensorSettings) => api.censorSet({ ...s, words: text.split(/[,;\n]/) }).catch(fail);
  const saveWords = () => {
    if (text !== saved) save(settings);
  };
  const sound = SOUND.find((o) => o.value === settings.sound);
  return (
    <div className="karaoke-censor">
      <label className="check">
        <input type="checkbox" checked={settings.on} onChange={(e) => save({ ...settings, on: e.target.checked })} />
        Цензура включена
      </label>
      <textarea
        value={text}
        rows={2}
        placeholder="Запретные слова через запятую"
        spellCheck={false}
        onChange={(e) => setText(e.target.value)}
        onBlur={saveWords}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) saveWords();
        }}
      />
      <div className="censor-row">
        <span className="dim">Совпадение</span>
        {MATCHING.map((o) => (
          <button key={o.value} className={`chip ${settings.matching === o.value ? "on" : ""}`} title={o.hint} onClick={() => save({ ...settings, matching: o.value })}>
            {o.label}
          </button>
        ))}
      </div>
      <div className="censor-row">
        <label className="check" title="В тексте на экране видео и на экране певца — звёздочки вместо слова">
          <input type="checkbox" checked={settings.screen} onChange={(e) => save({ ...settings, screen: e.target.checked })} />
          Звёздочки на экранах
        </label>
        <span className="dim">Звук</span>
        {SOUND.map((o) => (
          <button key={o.value} className={`chip ${settings.sound === o.value ? "on" : ""}`} title={o.hint} onClick={() => save({ ...settings, sound: o.value })}>
            {o.label}
          </button>
        ))}
      </div>
      <p className="hint">
        {sound?.hint}. Время слова берётся из текста песни: точное, если у слов есть свои метки времени (редактор текста их ставит), иначе — примерное по строке, с запасом.
      </p>
    </div>
  );
}

/** Singer's name and a song search: a click puts the song in the queue. */
function AddSong({ tracks, byPath }: { tracks: LibraryTrack[]; byPath: Map<string, LibraryTrack> }) {
  const [singer, setSinger] = useState("");
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState(0);
  const songBox = useRef<HTMLInputElement>(null);
  const found = useMemo(() => findSongs(tracks, query), [tracks, query]);
  const add = (t: LibraryTrack) => {
    api.karaokeAdd([t.path], singer, false).then(() => {
      const song = songOf(t.path, byPath);
      useStore.getState().notify(`Караоке: ${singer.trim() || "без имени"} — ${song.title}`);
      setQuery("");
      setCursor(0);
      songBox.current?.focus();
    }, fail);
  };
  return (
    <div className="karaoke-add">
      <input className="k-new-singer" placeholder="Имя певца" maxLength={40} value={singer} onChange={(e) => setSinger(e.target.value)} onKeyDown={(e) => e.key === "Enter" && songBox.current?.focus()} />
      <div className="k-find">
        <input
          ref={songBox}
          className="search"
          placeholder="Песня: название или исполнитель"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setCursor(0);
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown") setCursor((c) => Math.min(c + 1, found.length - 1));
            else if (e.key === "ArrowUp") setCursor((c) => Math.max(c - 1, 0));
            else if (e.key === "Enter" && found[cursor]) add(found[cursor]);
            else if (e.key === "Escape") setQuery("");
            else return;
            e.preventDefault();
          }}
        />
        {query.trim() && (
          <div className="k-found">
            {found.length === 0 ? (
              <div className="k-none">Ничего не найдено</div>
            ) : (
              found.map((t, i) => (
                <button key={t.path} className={`k-hit ${i === cursor ? "cursor" : ""}`} onMouseEnter={() => setCursor(i)} onClick={() => add(t)}>
                  <span className="k-hit-title">{t.title}</span>
                  <span className="dim">{t.artist}</span>
                  {/\.zip$/i.test(t.path) && <span className="k-tag">ZIP</span>}
                </button>
              ))
            )}
          </div>
        )}
      </div>
    </div>
  );
}

function Row({
  entry,
  index,
  queue,
  sung,
  starting,
}: {
  entry: KaraokeEntry;
  index: number;
  queue: KaraokeEntry[];
  sung: number;
  starting: boolean;
}) {
  const [name, setName] = useState(entry.singer);
  const [was, setWas] = useState(entry.singer);
  // The name changed elsewhere: show it.
  if (entry.singer !== was) {
    setWas(entry.singer);
    setName(entry.singer);
  }
  const song = { title: entry.title, artist: entry.artist };
  const edit = (singer: string, key: number) => api.karaokeEdit(entry.id, singer, key).catch(fail);
  const commit = () => {
    if (name.trim() !== entry.singer) edit(name, entry.key);
  };
  const move = (before: number | null) => api.karaokeMove(entry.id, before).catch(fail);
  return (
    <div className={`k-row ${index % 2 ? "odd" : ""}`}>
      <span className="k-pos">{index + 1}</span>
      <input
        className="k-singer"
        placeholder="Имя певца"
        maxLength={40}
        value={name}
        onChange={(e) => setName(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === "Enter") (e.target as HTMLInputElement).blur();
          if (e.key === "Escape") setName(entry.singer);
        }}
      />
      <span className="k-song" title={entry.path}>
        {song.title}
        {song.artist && <span className="dim"> — {song.artist}</span>}
      </span>
      <span className="k-sung" title="Сколько песен этот певец уже спел за последние 12 часов">
        {sung ? `спето: ${sung}` : ""}
      </span>
      <span className="k-key" title="Тональность для певца, в полутонах">
        <button className="small" disabled={entry.key <= -KEY_RANGE} onClick={() => edit(entry.singer, entry.key - 1)}>
          −
        </button>
        <span className={`k-key-value ${entry.key ? "moved" : ""}`}>{keyLabel(entry.key)}</span>
        <button className="small" disabled={entry.key >= KEY_RANGE} onClick={() => edit(entry.singer, entry.key + 1)}>
          +
        </button>
      </span>
      <span className="k-actions">
        <button className="small" title="Петь сейчас" disabled={starting} onClick={() => api.karaokeSing(entry.id).catch(fail)}>
          ▶
        </button>
        <button className="small" title="Выше" disabled={index === 0} onClick={() => move(queue[index - 1].id)}>
          ↑
        </button>
        <button className="small" title="Ниже" disabled={index === queue.length - 1} onClick={() => move(queue[index + 2]?.id ?? null)}>
          ↓
        </button>
        <button className="small" title="Убрать из очереди" onClick={() => api.karaokeRemove(entry.id).catch(fail)}>
          ✕
        </button>
      </span>
    </div>
  );
}
