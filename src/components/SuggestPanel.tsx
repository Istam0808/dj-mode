import { useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { useShallow } from "zustand/react/shallow";
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { download, songLabel, useDownloads, type Download } from "../lib/downloads";
import { formatBpm, formatTime, pitchSemitones, shiftedKey } from "../lib/format";
import { DECK_COLORS, DECK_NAMES, live, shownDecks, useStore } from "../lib/store";
import { askPlans, mixLength, planText, retryOnline, setPicksSetting, unwantOnline, unwantPlans, usePicks, usePlans, wantOnline, wantPlans } from "../lib/picks";
import { heardBpm, KEY_MATCH, scoreGrade, shiftLabel } from "../lib/suggest";
import { mixLine, whyText } from "../lib/mixTiming";
import { useMix } from "../lib/mixwatch";
import { timesLabel } from "../lib/linkText";
import { useTrackLinks } from "../lib/trackLinks";
import type { DownloadTools, Mood, Picks, TrackLinks, WebTrack } from "../lib/types";
import { LinkToggle } from "./DeckLinks";

const fail = (e: unknown) => useStore.getState().notify(String(e));

const MOODS: { id: Mood; label: string; title: string }[] = [
  { id: "keep", label: "≈ Держать", title: "Та же энергия" },
  { id: "up", label: "↗ Поднять", title: "Энергия выше, тональность с подъёмом" },
  { id: "down", label: "↘ Успокоить", title: "Энергия ниже" },
];

const MOOD_KEY = "djmode.suggest.mood";

const HEARD = "Темп и тональность — по 30-секундному отрывку из каталога";

/** A key shift as Key Match would make it: "тон +1". */
function keyFixLabel(fix: number): string {
  return `тон ${fix > 0 ? "+" : "−"}${Math.abs(fix)}`;
}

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

/** The library's copy of a catalogue track: had, or just downloaded. */
function haveOf(t: WebTrack, jobs: Record<string, Download>): string | null {
  const job = jobs[String(t.id)];
  return t.have ?? (job?.state === "done" && job.path ? job.path : null);
}

/** «переход через 1:05 · с 3:44» on the deck's strip, from the mix being
 * planned (mixwatch) when it goes out of this deck. Its own component: it
 * follows the playhead, once a second. */
function MixSoon({ deck, path }: { deck: number; path: string }) {
  const advice = useMix((s) => (s.from === deck ? s.advice : null));
  const pos = useStore((s) => Math.floor(s.status?.decks[deck]?.position ?? 0));
  const tempo = useStore((s) => s.status?.decks[deck]?.tempo ?? 0);
  const playing = useStore((s) => !!s.status?.decks[deck]?.playing);
  if (!advice || advice.from !== path || pos >= advice.outAt + advice.len) return null;
  const at = formatTime(advice.outAt);
  const text =
    pos >= advice.outAt
      ? `переход идёт · с ${at}`
      : playing
        ? `переход через ${formatTime((advice.outAt - pos) / Math.max(0.01, 1 + tempo))} · с ${at}`
        : `переход с ${at}`;
  const to = advice.to;
  return (
    <button
      className="sg-soon"
      disabled={!to}
      title={`Переход с ${at} (${whyText(advice.whyOut)}), ${mixLength(advice)}${to ? ". Щелчок — редактор перехода" : ""}`}
      onClick={() => to && useStore.setState({ editing: { kind: "transition", from: path, to } })}
    >
      {text}
    </button>
  );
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
  const webOn = usePicks((s) => s.web);
  const previewsOn = usePicks((s) => s.previews);
  const showNext = usePicks((s) => s.showNext);
  const web = usePicks((s) => s.online[deck]) ?? null;
  const playing = useStore(useShallow((s) => s.status?.decks.map((d) => !!d?.playing) ?? []));
  const plans = usePlans(deck);
  const [picks, setPicks] = useState<Picks | null>(null);
  const [heard, setHeard] = useState<{ path: string; near: TrackLinks["near"] } | null>(null);
  const epoch = useTrackLinks((s) => s.epoch);
  const [tools, setTools] = useState<DownloadTools | null>(null);
  const [sounds, setSounds] = useState(0);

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
  // its tempo or key, the mood, the links or the library change.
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
  }, [path, bpm, camelot, mood, exclude, library, sounds, epoch]);

  // What played near this track in past sets and is not linked yet.
  useEffect(() => {
    if (!path) return;
    let alive = true;
    api.trackLinks(path).then((l) => alive && setHeard({ path, near: l?.near ?? [] }), fail);
    return () => {
      alive = false;
    };
  }, [path, epoch]);
  const near = heard && heard.path === path ? heard.near : [];

  // The catalogue, worked out in the background (picks.ts): this panel
  // wants this deck's answer while it is open.
  const webKey = meta && (meta.artist || meta.title) ? `${meta.artist.trim()}|${meta.title.trim()}` : "";
  useEffect(() => {
    wantOnline(deck);
    return () => unwantOnline(deck);
  }, [deck, webKey, webOn, previewsOn]);
  const webNow = web && web.key === webKey ? web : null;

  // A download that finished is in the library now.
  const libraryPaths = useMemo(() => new Set(library.tracks.map((t) => t.path)), [library]);
  const analysed = useMemo(() => new Set(library.tracks.filter((t) => t.analyzed).map((t) => t.path)), [library]);

  // When to mix into the best analysed picks and the catalogue's tracks
  // the library has (picks.ts asks a moment later, and again when the
  // deck's bars or how it is heard change).
  const planPaths = useMemo(() => {
    const mine = (picks?.picks ?? []).filter((p) => p.track.analyzed).slice(0, 12).map((p) => p.track.path);
    const have = (webNow?.data?.tracks ?? []).map((t) => haveOf(t, jobs)).filter((p): p is string => !!p && analysed.has(p));
    return [...new Set([...mine, ...have])].join("\n");
  }, [picks, webNow, jobs, analysed]);
  useEffect(() => {
    wantPlans(deck);
    return () => unwantPlans(deck);
  }, [deck]);
  useEffect(() => {
    if (path && planPaths) askPlans(deck, planPaths.split("\n"));
  }, [deck, path, planPaths, bpm, camelot, info?.structure]);

  const setMoodKept = (m: Mood) => {
    setMood(m);
    localStorage.setItem(MOOD_KEY, m);
  };
  const setWebKept = (on: boolean) => setPicksSetting("web", on);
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
    const have = haveOf(t, jobs);
    if (have) {
      const plan = plans?.[have];
      return (
        <span className="sg-have" title={libraryPaths.has(have) ? `${have}${plan ? `\n${planText(plan, deck, false)}` : ""}` : `${have}\n(ещё не в библиотеке)`}>
          ✓ есть {loadButtons(have)}
        </span>
      );
    }
    if (job?.state === "running") {
      return (
        <span className="sg-dl-state" title="Скачивается">
          <span className="sg-dl-bar" style={{ "--p": `${job.progress}%` } as React.CSSProperties} />
          {Math.round(job.progress)}%
          <button className="sg-x" title="Остановить" onClick={() => api.downloadCancel(String(t.id)).catch(fail)}>
            ✕
          </button>
        </span>
      );
    }
    const tip = (d: number) => {
      const on = decks[d]?.meta;
      if (playing[d]) return `${DECK_NAMES[d]} играет`;
      return `Скачать с YouTube и поставить на деку ${DECK_NAMES[d]}${on ? ` — заменит «${on.title || songLabel(on)}»` : ""}`;
    };
    return (
      <>
        {targets.map((d) => (
          <button
            key={d}
            className={`small sg-dl-deck ${decks[d]?.meta ? "replaces" : ""}`}
            style={{ "--deck": DECK_COLORS[d] } as React.CSSProperties}
            disabled={!tools?.ytdlp || playing[d]}
            title={tools?.ytdlp ? tip(d) : "Для скачивания нужна программа yt-dlp"}
            onClick={() => download(t, fail, d)}
          >
            ⬇ {DECK_NAMES[d]}
          </button>
        ))}
        <button
          className="small sg-dl"
          disabled={!tools?.ytdlp}
          title={tools?.ytdlp ? `Скачать с YouTube в «${tools.folder}» и добавить в библиотеку` : "Для скачивания нужна программа yt-dlp"}
          onClick={() => download(t, fail)}
        >
          {job?.state === "error" ? "⟳ Ещё раз" : "⬇"}
        </button>
      </>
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
            <MixSoon deck={deck} path={meta.path} />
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
                const plan = plans?.[t.path];
                const why = [...p.why.slice(0, 3), ...p.warn];
                return (
                  <div
                    key={t.path}
                    className="sg-row tl-row"
                    onDoubleClick={() => loadElsewhere(deck, t.path)}
                    title={`${t.path}${why.length ? `\n${why.join(", ")}` : ""}${plan ? `\n${planText(plan, deck, false)}` : ""}\nДвойной щелчок — на свободную деку`}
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
                    <span className="sg-num sg-energy" title="Энергия, 1–10">
                      {p.energy != null ? Math.round(p.energy) : ""}
                    </span>
                    <span className="sg-mix">
                      {plan ? (
                        <span className="sg-mix-at">{mixLine(plan)}</span>
                      ) : !t.analyzed || plan === null ? (
                        <span className="sg-mix-at" title="время перехода появится после анализа">
                          —
                        </span>
                      ) : (
                        <span className="sg-mix-at" />
                      )}
                      <button
                        className="sg-mix-edit"
                        title={`Редактор перехода: из трека деки ${DECK_NAMES[deck]} в этот`}
                        onClick={() => useStore.setState({ editing: { kind: "transition", from: meta.path, to: t.path } })}
                        onDoubleClick={(e) => e.stopPropagation()}
                      >
                        ⇄
                      </button>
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
                    <span className="c-load">
                      <LinkToggle from={meta.path} to={t.path} linked={!!p.link} />
                      {loadButtons(t.path)}
                    </span>
                  </div>
                );
              })}
            </div>
          )}

          {near.length > 0 && (
            <>
              <div className="sg-head">
                <span>Звучали рядом</span>
                <span className="hint">в прошлых сетах: до 5 треков до и после</span>
              </div>
              <div className="sg-list">
                {near.map(({ track: t, times }) => (
                  <div
                    key={t.path}
                    className="sg-row tl-near"
                    onDoubleClick={() => loadElsewhere(deck, t.path)}
                    title={`${t.path}\nДвойной щелчок — на свободную деку`}
                  >
                    <span className="sg-name">
                      <b>{t.title}</b>
                      <span>{t.artist}</span>
                    </span>
                    <span className="sg-num">{t.bpm ? formatBpm(t.bpm) : ""}</span>
                    <span className="sg-num">{t.camelot ?? t.key ?? ""}</span>
                    <span className="tl-times">{timesLabel(times)}</span>
                    <span className="c-load">
                      <LinkToggle from={meta.path} to={t.path} linked={false} />
                      {loadButtons(t.path)}
                    </span>
                  </div>
                ))}
              </div>
            </>
          )}

          <div className="sg-head">
            <span>В интернете</span>
            <label
              className="sg-check"
              title="Спрашивать открытый каталог Deezer о похожих треках: туда уходят артист и название; когда трек заиграл, поиск запускается сам"
            >
              <input type="checkbox" checked={webOn} onChange={(e) => setWebKept(e.target.checked)} />
              искать похожие
            </label>
            <label
              className="sg-check"
              title="Скачивать 30-секундные отрывки с сервера Deezer, чтобы узнать темп и тональность: около 7 МБ на новый трек"
            >
              <input type="checkbox" checked={previewsOn} disabled={!webOn} onChange={(e) => setPicksSetting("previews", e.target.checked)} />
              тон по отрывкам
            </label>
            <label className="sg-check" title="Строка «Дальше» над списком треков: лучшие варианты к играющему треку">
              <input type="checkbox" checked={showNext} onChange={(e) => setPicksSetting("showNext", e.target.checked)} />
              строка «Дальше»
            </label>
            {webNow?.data && <span className="hint">похожие на {webNow.data.artist}: ближе по темпу и тональности — выше</span>}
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
          ) : webNow?.error ? (
            <p className="hint warn sg-pad">
              {webNow.error}{" "}
              <button className="small" onClick={() => retryOnline(deck)}>
                Ещё раз
              </button>
            </p>
          ) : !webNow?.data ? (
            <p className="hint sg-pad">
              {webNow?.progress ? `Слушаю отрывки: ${webNow.progress.done} из ${webNow.progress.total}…` : "Спрашиваю каталог…"}
            </p>
          ) : (
            <div className="sg-list">
              {webNow.loading && webNow.progress && (
                <p className="hint sg-pad">
                  Слушаю отрывки: {webNow.progress.done} из {webNow.progress.total}…
                </p>
              )}
              {webNow.data.tracks.map((t) => (
                <div key={t.id} className="sg-row web">
                  <span className={`sg-score ${scoreGrade(t.fit)}`} title="Насколько подходит, из 100: похожесть, темп и тональность">
                    {t.fit}
                  </span>
                  {t.cover ? <img className="sg-cover" src={t.cover} alt="" loading="lazy" /> : <span className="sg-cover" />}
                  <span className="sg-name">
                    <b>{t.title}</b>
                    <span>
                      {t.artist}
                      {t.duration ? ` · ${formatTime(t.duration)}` : ""}
                    </span>
                  </span>
                  <span
                    className="sg-num"
                    title={t.shift != null ? `Подстроить темп: ${shiftLabel(t.shift)}${t.heard ? `\n${HEARD}` : ""}` : "Темп неизвестен"}
                  >
                    {t.bpm ? `${t.heard ? "≈" : ""}${formatBpm(t.bpm)}` : "—"}
                    <small>{shiftLabel(t.shift)}</small>
                  </span>
                  <span
                    className={`sg-num ${t.keyMatch ? "match" : ""}`}
                    title={t.camelot ? `${t.key ?? t.camelot}${t.keyMatch ? ` · ${KEY_MATCH[t.keyMatch]}` : ""}${t.heard ? " · по отрывку" : ""}` : "Тональность неизвестна"}
                  >
                    {t.camelot ?? "—"}
                    {t.keyFix != null && (
                      <small className="sg-fix" title={`Тональности не сочетаются: Key Match на ${t.keyFix > 0 ? "+" : "−"}${Math.abs(t.keyFix)} полутон`}>
                        {keyFixLabel(t.keyFix)}
                      </small>
                    )}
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
