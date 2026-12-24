// "Дальше после A": the best next tracks for the deck the music comes
// from, one line over the library: from the library (a click puts one on a
// free deck) and, while it plays, from the open catalogue (a click
// downloads it onto a free deck).
import { useRef } from "react";
import { download, useDownloads } from "../lib/downloads";
import { formatBpm } from "../lib/format";
import { mixLine, whyText } from "../lib/mixTiming";
import { usePicks, usePlans } from "../lib/picks";
import { DECK_NAMES, live, shownDecks, useStore } from "../lib/store";
import { freeDeck, KEY_MATCH, scoreGrade, shiftLabel } from "../lib/suggest";
import { LinkIcon, useDragOver } from "./DeckLinks";

/** a0 b0 a1 b1 a2: the catalogue's picks are seen even when few fit. */
function interleave<T>(a: T[], b: T[]): T[] {
  const out: T[] = [];
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    if (i < a.length) out.push(a[i]);
    if (i < b.length) out.push(b[i]);
  }
  return out;
}

export function NextBar() {
  const show = usePicks((s) => s.showNext);
  const lead = usePicks((s) => s.lead);
  const leadPath = usePicks((s) => s.leadPath);
  const local = usePicks((s) => s.local);
  const hiddenFor = usePicks((s) => s.hiddenFor);
  const web = usePicks((s) => (s.lead != null ? s.online[s.lead] : undefined));
  const webOn = usePicks((s) => s.web);
  const jobs = useDownloads((s) => s.jobs);
  const four = useStore((s) => s.fourDecks);
  const decks = useStore((s) => s.decks);
  const playing = useStore((s) => (lead != null ? !!s.status?.decks[lead]?.playing : false));
  const plans = usePlans(lead);
  // Tracks dragged from the library: let go here, they are linked to the lead's.
  const bar = useRef<HTMLDivElement>(null);
  const dragging = useStore((s) => s.drag != null);
  const over = useDragOver(bar);
  if (!show || lead == null || !leadPath || hiddenFor === leadPath || (!local.length && !web?.data)) return null;

  const notify = useStore.getState().notify;
  const target = () => {
    const snap = live.status?.decks ?? [];
    const ds = decks.map((d, i) => ({ playing: !!snap[i]?.playing, loaded: !!snap[i]?.loaded || !!d.meta }));
    return freeDeck(ds, shownDecks(four), lead);
  };
  const to = target();
  const online = webOn && playing && web?.data ? web.data.tracks.filter((t) => !t.have).slice(0, 2) : [];

  // When to mix, once planned: «Переход: 3:44 → 0:32 · 8 т. — начало аутро».
  const timing = (path: string) => {
    const a = plans?.[path];
    return a ? `\nПереход: ${mixLine(a)} — ${whyText(a.whyOut)}` : "";
  };
  const libraryChips = local.slice(0, 3).map((p) => (
    <button
      key={p.track.path}
      className="next-chip"
      title={`${p.track.artist ? `${p.track.artist} — ` : ""}${p.track.title}\nСовпадение ${p.score} из 100${p.shift != null ? ` · темп ${shiftLabel(p.shift)}` : ""}${p.key ? ` · ${KEY_MATCH[p.key]}` : ""}${p.why.length ? ` · ${p.why.slice(0, 3).join(", ")}` : ""}${timing(p.track.path)}\nЩелчок — на свободную деку`}
      onClick={() => {
        const d = target();
        if (d == null) notify("Свободной деки нет — поставьте одну на паузу");
        else useStore.getState().loadTrack(d, p.track.path);
      }}
    >
      <span className={`next-score ${scoreGrade(p.score)}`}>{p.score}</span>
      {p.link && <LinkIcon />}
      <span className="next-title">{p.track.title}</span>
      {p.track.camelot && <span className={`next-num ${p.key ? "match" : ""}`}>{p.track.camelot}</span>}
    </button>
  ));
  const webChips = online.map((t) => {
    const job = jobs[String(t.id)];
    const state = job?.state === "running" ? `${Math.round(job.progress)}%` : job?.state === "done" ? `✓ ${job.deck != null ? DECK_NAMES[job.deck] : "в библиотеке"}` : null;
    return (
      <button
        key={t.id}
        className="next-chip web"
        disabled={to == null && !state}
        title={`${t.artist} — ${t.title} (в интернете)\nСовпадение ${t.fit} из 100${t.bpm != null ? ` · ${t.heard ? "≈" : ""}${formatBpm(t.bpm)} BPM ${shiftLabel(t.shift)}` : ""}${t.camelot ? ` · ${t.camelot}` : ""}${t.keyMatch ? ` · ${KEY_MATCH[t.keyMatch]}` : ""}${t.heard ? "\nТемп и тональность — по 30-секундному отрывку из каталога" : ""}\n${to != null ? `Скачать с YouTube и поставить на деку ${DECK_NAMES[to]}` : "Свободной деки нет"}`}
        onClick={() => {
          if (job?.state === "running" || job?.state === "done") return;
          const d = target();
          if (d == null) notify("Свободной деки нет — поставьте одну на паузу");
          else download(t, notify, d);
        }}
      >
        <span className={`next-score ${scoreGrade(t.fit)}`}>{t.fit}</span>
        <span className="next-title">{t.title}</span>
        {t.camelot && <span className={`next-num ${t.keyMatch ? "match" : ""}`}>{t.camelot}</span>}
        <span className="next-dl">{state ?? (to != null ? `⬇ ${DECK_NAMES[to]}` : "⬇")}</span>
      </button>
    );
  });

  if (over) {
    return (
      <div ref={bar} className="next-bar tl-target over" data-link={lead}>
        <LinkIcon />
        <span className="next-label">Отпустите — связать с треком на деке {DECK_NAMES[lead]}</span>
      </div>
    );
  }
  return (
    <div ref={bar} className={`next-bar ${dragging ? "tl-target" : ""}`} data-link={dragging ? lead : undefined}>
      <span className="next-label">Дальше после {DECK_NAMES[lead]}:</span>
      <div className="next-chips">
      {interleave(libraryChips, webChips)}
      </div>
      <button className="next-all" title="Все варианты: панель «Подбор переходов»" onClick={() => useStore.getState().openSource({ kind: "suggest", deck: lead })}>
        Все →
      </button>
      <button className="next-x" title="Скрыть для этого трека" onClick={() => usePicks.setState({ hiddenFor: leadPath })}>
        ✕
      </button>
    </div>
  );
}
