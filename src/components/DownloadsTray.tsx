// Downloads under way and finished this session, bottom left: progress,
// where each goes, a stop button, and the finished ones' deck buttons.
import { useState } from "react";
import { api } from "../lib/api";
import { clearDownloads, useDownloads, type Download } from "../lib/downloads";
import { DECK_NAMES, useStore } from "../lib/store";

function where(j: Download): string {
  if (j.state === "running") {
    if (j.phase === "convert") return "обрабатываю…";
    if (j.phase === "place") return "ставлю…";
    const to = j.deck != null ? ` → ${DECK_NAMES[j.deck]}` : j.target === "free" ? " → своб. дека" : "";
    return `${Math.round(j.progress)}%${to}`;
  }
  if (j.state === "done") return j.deck != null ? `на деке ${DECK_NAMES[j.deck]}` : "в библиотеке";
  if (j.state === "cancelled") return "остановлено";
  return "";
}

/** One line for the closed tray: "⬇ 2 · 63%", "✓ 3", "! 1". */
export function traySummary(list: Pick<Download, "state" | "progress">[]): string {
  const running = list.filter((j) => j.state === "running");
  const parts: string[] = [];
  if (running.length) parts.push(`⬇ ${running.length} · ${Math.round(running.reduce((a, j) => a + j.progress, 0) / running.length)}%`);
  const done = list.filter((j) => j.state === "done").length;
  if (done) parts.push(`✓ ${done}`);
  const failed = list.filter((j) => j.state === "error").length;
  if (failed) parts.push(`! ${failed}`);
  return parts.join("  ") || "Загрузки";
}

export function DownloadsTray() {
  const jobs = useDownloads((s) => s.jobs);
  const four = useStore((s) => s.fourDecks);
  const [open, setOpen] = useState(false);
  const list = Object.values(jobs).reverse();
  if (!list.length) return null;
  const finished = list.some((j) => j.state !== "running");
  const fail = (e: unknown) => useStore.getState().notify(String(e));
  if (!open) {
    return (
      <button className={`dl-pill ${list.some((j) => j.state === "error") ? "bad" : ""}`} onClick={() => setOpen(true)} title="Загрузки: показать">
        {traySummary(list)}
      </button>
    );
  }
  return (
    <div className="dl-tray" aria-label="Загрузки">
      <div className="dl-head">
        <span>Загрузки</span>
        {finished && (
          <button className="small" onClick={clearDownloads} title="Убрать законченные">
            Очистить
          </button>
        )}
        <button className="dl-x" onClick={() => setOpen(false)} title="Свернуть">
          ▾
        </button>
      </div>
      {list.slice(0, 6).map((j) => (
        <div key={j.id} className={`dl-row ${j.state}`}>
          <div className="dl-line">
            <span className="dl-label" title={j.label}>
              {j.label || "…"}
            </span>
            <span className="dl-where">{where(j)}</span>
            {j.state === "running" && (
              <button className="dl-x" title="Остановить" onClick={() => api.downloadCancel(j.id).catch(fail)}>
                ✕
              </button>
            )}
            {j.state === "done" &&
              j.path &&
              DECK_NAMES.slice(0, four ? 4 : 2).map((x, d) => (
                <button key={x} className="dl-load" title={`Поставить на деку ${x}`} onClick={() => useStore.getState().loadTrack(d, j.path!)}>
                  {x}
                </button>
              ))}
          </div>
          {j.state === "running" && <div className="dl-bar" style={{ "--p": `${j.phase === "convert" || j.phase === "place" ? 100 : j.progress}%` } as React.CSSProperties} />}
          {j.state === "error" && j.message && <div className="dl-msg">{j.message}</div>}
          {j.state === "done" && j.message && <div className="dl-msg note">{j.message}</div>}
        </div>
      ))}
      {list.length > 6 && <div className="dl-more">и ещё {list.length - 6}</div>}
    </div>
  );
}
