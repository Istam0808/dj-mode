import { useState } from "react";
import { api } from "../lib/api";
import { useStore } from "../lib/store";
import { useUpdate } from "../lib/update";
import { percent, shortNotes, waitReason } from "../lib/updateInfo";
import { useVideoOut } from "../video/avout";

/** What keeps the app from restarting right now, if anything. */
function useWait(): string | null {
  const playing = useStore((s) => s.status?.decks.some((d) => d.playing) ?? false);
  const recording = useStore((s) => s.record.recording);
  const video = useVideoOut((s) => !!s.status.file);
  const live = useStore((s) => s.cast.live);
  return waitReason({ playing, recording, video, live });
}

/** "An update has come — please update": its progress, what is new, one click to install. */
export function UpdateBanner() {
  const { status, hidden } = useUpdate();
  const wait = useWait();
  const [asked, setAsked] = useState(false);
  if (!status?.version || hidden) return null;
  const { phase, version, current } = status;
  const pct = percent(status.done, status.total);
  const notes = shortNotes(status.notes);
  const install = () => {
    setAsked(true);
    api.updateInstall().catch((e) => {
      setAsked(false);
      useStore.getState().notify(String(e));
    });
  };
  const retry = () => api.updateCheck().catch((e) => useStore.getState().notify(String(e)));
  const installing = phase === "installing" || (asked && phase !== "error");

  return (
    <div className="update-banner" role="status">
      <div className="update-head">
        <b>Пришло обновление {version}</b>
        <span className="dim"> · у вас {current}</span>
        <button className="icon-btn" title="Напомнить позже (кнопка «Обновление» вверху)" onClick={() => useUpdate.setState({ hidden: true })}>
          ×
        </button>
      </div>
      <p>{installing ? "Ставлю обновление — приложение сейчас перезапустится…" : "Обновите, пожалуйста: это займёт несколько секунд."}</p>
      {notes.length > 0 && (
        <ul className="update-notes">
          {notes.map((l, i) => (
            <li key={i}>{l.replace(/^[-*]\s*/, "")}</li>
          ))}
        </ul>
      )}
      {phase === "downloading" && (
        <div className="update-progress" title="Скачивается в фоне">
          <span style={{ width: `${pct ?? 30}%` }} className={pct == null ? "busy" : ""} />
        </div>
      )}
      {phase === "error" && <p className="error">{status.message}</p>}
      {!installing && wait && phase !== "error" && <p className="hint">{wait}</p>}
      <div className="update-actions">
        {phase === "error" ? (
          <button className="small" onClick={retry}>
            Повторить
          </button>
        ) : (
          <button className="small primary" disabled={installing || !!wait || phase === "checking"} onClick={install}>
            {installing ? "Обновляю…" : phase === "downloading" ? `Обновить${pct != null ? ` · ${pct} %` : ""}` : "Обновить сейчас"}
          </button>
        )}
        <button className="small" onClick={() => useUpdate.setState({ hidden: true })}>
          Позже
        </button>
      </div>
    </div>
  );
}

/** In the top bar while an update waits: brings the banner back. */
export function UpdateButton() {
  const { status, hidden } = useUpdate();
  if (!status?.version || !hidden || status.phase === "latest") return null;
  return (
    <button className="small update-chip" title={`Пришло обновление ${status.version}`} onClick={() => useUpdate.setState({ hidden: false })}>
      ⬆ Обновление
    </button>
  );
}

/** Settings: the version, looking now, and installing by itself. */
export function UpdateSection() {
  const status = useUpdate((s) => s.status);
  if (!status) return null;
  const { phase, settings } = status;
  const set = (patch: Partial<typeof settings>) => api.updateSettings({ ...settings, ...patch }).catch((e) => useStore.getState().notify(String(e)));
  const line =
    phase === "off"
      ? "Эта сборка не обновляется сама — поставьте приложение из релиза на GitHub."
      : phase === "checking"
        ? "Проверяю…"
        : phase === "latest"
          ? "У вас последняя версия."
          : phase === "error"
            ? status.message
            : status.version
              ? `Есть обновление ${status.version}.`
              : null;
  return (
    <section className="record-settings">
      <h3>Обновления</h3>
      <p className="hint">
        Версия {status.current}
        {line && ` · ${line}`}
      </p>
      <label className="check">
        <input type="checkbox" checked={settings.check} disabled={phase === "off"} onChange={(e) => set({ check: e.target.checked })} />
        Проверять при запуске (последний релиз на GitHub)
      </label>
      <label className="check">
        <input type="checkbox" checked={settings.auto} disabled={phase === "off" || !settings.check} onChange={(e) => set({ auto: e.target.checked })} />
        Ставить само при запуске, пока на деках ничего нет
      </label>
      <button className="small" disabled={phase === "off" || phase === "checking" || phase === "downloading" || phase === "installing"} onClick={() => api.updateCheck().catch((e) => useStore.getState().notify(String(e)))}>
        Проверить сейчас
      </button>
      <p className="hint">Ставится только обновление, подписанное ключом проекта. Во время игры, записи и трансляции приложение не перезапускается.</p>
    </section>
  );
}
