import { useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { api } from "../lib/api";
import { openHid } from "../lib/controllersInfo";
import { fileStamp, formatBytes, formatClock, formatDuration, formatTime } from "../lib/format";
import { inUse, shows } from "../lib/look";
import { useSchedule } from "../lib/schedule";
import { DECK_COLORS, DECK_NAMES, live, useStore } from "../lib/store";
import { VideoButton } from "../video/VideoPanel";
import { AnnounceButton } from "./AnnouncePanel";
import { UpdateButton } from "./UpdateBanner";
import { ScheduleButton } from "./SchedulePanel";

function RecButton() {
  const r = useStore((s) => s.record);
  const autoStart = useStore((s) => s.recordAutoStart);
  const notify = useStore((s) => s.notify);
  const [busy, setBusy] = useState(false);
  const toggle = async () => {
    if (busy) return;
    setBusy(true);
    try {
      if (r.recording) await api.recordStop();
      else await api.recordStart(fileStamp());
    } catch (e) {
      notify(String(e));
    } finally {
      setBusy(false);
    }
  };
  const help = r.recording
    ? `Идёт запись: ${r.folder}/${r.file}${r.tracks ? `\nТреков в треклисте: ${r.tracks}` : ""}${r.dropped ? `\nПотеряно кадров: ${r.dropped} — диск не успевает` : ""}\nКлик — остановить`
    : `Записать микс в файл. Формат, папка, автозапуск — в настройках ⚙${autoStart ? "\nАвтозапуск включён: запись начнётся, когда заиграет музыка" : ""}`;
  return (
    <button className={`rec-btn ${r.recording ? "on" : ""} ${r.dropped ? "lossy" : ""}`} onClick={toggle} title={help} aria-pressed={r.recording}>
      <span className="rec-dot" />
      {!r.recording ? "REC" : r.waiting ? "ЖДУ ЗВУК" : `${formatDuration(r.secs)} · ${formatBytes(r.bytes)}`}
    </button>
  );
}

const CAST_WHERE = { direct: "напрямую", icecast: "Icecast", shoutcast: "Shoutcast" } as const;

/** The live stream: start it; while on, a panel with where it goes and Stop
 * (so a stray click doesn't cut the stream). */
function CastButton() {
  const c = useStore((s) => s.cast);
  const notify = useStore((s) => s.notify);
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const away = (e: MouseEvent) => {
      if (!box.current?.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener("mousedown", away);
    return () => window.removeEventListener("mousedown", away);
  }, [open]);
  useEffect(() => {
    if (!c.live) setOpen(false);
  }, [c.live]);
  const start = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await api.broadcastStart();
    } catch (e) {
      notify(String(e));
    } finally {
      setBusy(false);
    }
  };
  const stop = () => {
    setOpen(false);
    api.broadcastStop().catch((e) => notify(String(e)));
  };
  if (!c.live) {
    return (
      <button className="cast-btn" onClick={start} disabled={busy} title="Трансляция микса: напрямую слушателям или на радиосервер Icecast / Shoutcast. Настройки — в ⚙">
        <span className="cast-dot" />
        ЭФИР
      </button>
    );
  }
  const label =
    c.state === "connecting" ? "ПОДКЛЮЧЕНИЕ…" : c.state === "retrying" ? "ПЕРЕПОДКЛЮЧЕНИЕ…" : `${formatDuration(c.secs)}${c.target === "direct" ? ` · ${c.listeners} 🎧` : ""}`;
  return (
    <div className="cast-wrap" ref={box}>
      <button className={`cast-btn on ${c.state}`} onClick={() => setOpen((o) => !o)} aria-expanded={open} title={c.error ?? `В эфире (${CAST_WHERE[c.target]}). Клик — подробности и стоп`}>
        <span className="cast-dot" />
        {label}
      </button>
      {open && (
        <div className="cast-panel">
          <div className="cast-panel-head">
            <b>{c.state === "live" ? "В эфире" : c.state === "connecting" ? "Подключаюсь к серверу" : "Связь потеряна"}</b>
            <span>{CAST_WHERE[c.target]}</span>
          </div>
          {c.error && <p className="cast-error">{c.error}</p>}
          {c.title && <p className="cast-title">♪ {c.title}</p>}
          {c.target === "direct" && (
            <>
              <p className="cast-note">Слушатели открывают ссылку в браузере:</p>
              {c.links.map((l) => (
                <code key={l} className="cast-link" title="Выделите и скопируйте">
                  {l}
                </code>
              ))}
              <p className="cast-note">Слушают сейчас: {c.listeners}</p>
            </>
          )}
          <p className="cast-note">
            {formatDuration(c.secs)} · отправлено {formatBytes(c.bytes)}
          </p>
          <button className="small danger" onClick={stop}>
            Остановить трансляцию
          </button>
        </div>
      )}
    </div>
  );
}

function Clock() {
  const mode = useStore((s) => s.look.clock);
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const t = window.setInterval(() => setNow(new Date()), 1000);
    return () => window.clearInterval(t);
  }, []);
  return <span className="clock">{formatClock(now, mode)}</span>;
}

/** Sandbox: a button, and while it is on, what the audience hears. */
function SandboxBar() {
  const sb = useStore((s) => s.status?.sandbox ?? null);
  const deck = sb?.deck ?? 0;
  const info = useStore((s) => s.decks[deck]);
  const [now, setNow] = useState(0);
  useEffect(() => {
    if (!sb) return;
    // Between status updates, run the clock on.
    const t = window.setInterval(() => setNow(performance.now()), 200);
    return () => window.clearInterval(t);
  }, [sb]);
  if (!sb) {
    return (
      <button
        className="sandbox-btn"
        onClick={() => useStore.getState().sandboxStart()}
        title={"Sandbox: отрепетировать следующий переход в наушниках.\nЗал слышит трек, как он играл; всё, что вы делаете, — только в наушниках.\nВыход — трек продолжится с того места, где его слышит зал"}
      >
        SANDBOX
      </button>
    );
  }
  const playing = live.status?.sandbox;
  const pos = playing ? playing.position + Math.min((now - live.receivedAt) / 1000, 0.25) * (1 + playing.tempo) : sb.position;
  const left = Math.max(0, info.duration - pos);
  const meta = info.meta;
  const title = meta ? `${meta.artist ? `${meta.artist} — ` : ""}${meta.title}` : "";
  return (
    <div className={`sandbox-bar ${left < 30 ? "late" : ""}`} style={{ "--deck": DECK_COLORS[deck] } as React.CSSProperties}>
      <span className="sandbox-tag" title="Зал слышит этот трек, как он играл. Всё остальное — только в наушниках">
        В ЗАЛЕ <b>{DECK_NAMES[deck]}</b>
      </span>
      <span className="sandbox-title">{title}</span>
      <span className="sandbox-time" title={left < 30 ? "Трек в зале скоро кончится — пора вернуться" : "Осталось в зале"}>
        −{formatTime(left)}
      </span>
      <span className="sandbox-progress">
        <span style={{ width: `${info.duration ? Math.min(100, (pos / info.duration) * 100) : 0}%` }} />
      </span>
      <button className="sandbox-exit" onClick={() => useStore.getState().sandboxEnd()} title="Выйти из Sandbox: микшер вернётся как был, трек продолжится с того места, где его слышит зал">
        Вернуться
      </button>
    </div>
  );
}

/** Two decks or four on screen. */
function DecksSwitch() {
  const four = useStore((s) => s.fourDecks);
  const set = useStore((s) => s.setFourDecks);
  return (
    <div className="decks-switch" role="group" title="Сколько дек на экране">
      <button className={!four ? "on" : ""} onClick={() => set(false)} aria-pressed={!four}>
        2
      </button>
      <button className={four ? "on" : ""} onClick={() => set(true)} aria-pressed={four}>
        4
      </button>
    </div>
  );
}

export function TopBar() {
  const cpu = useStore((s) => s.status?.cpuLoad ?? 0);
  const running = useStore((s) => s.status?.running ?? false);
  const error = useStore((s) => s.status?.error ?? null);
  const rate = useStore((s) => s.status?.sampleRate ?? 0);
  const xruns = useStore((s) => s.status?.xruns ?? 0);
  const pct = Math.min(100, Math.round(cpu * 100));
  // In «Просто» each of these comes only while it is on.
  const layout = useStore((s) => s.look.layout);
  const sandbox = useStore((s) => shows(s.look.layout, "sandbox", inUse.sandbox(s.status)));
  const cast = useStore((s) => shows(s.look.layout, "cast", inUse.cast(s.cast)));
  const announce = useStore((s) => shows(s.look.layout, "announce", inUse.announce(s.status)));
  const midi = useStore((s) => shows(s.look.layout, "midi", inUse.midi(s.midiDevices) || inUse.midi(openHid(s.hid))));
  const decks = useStore((s) => shows(s.look.layout, "decks", inUse.decks(s.fourDecks)));
  const schedule = useSchedule((s) => shows(layout, "schedule", inUse.schedule(s.view)));
  return (
    <header className="topbar">
      <div className="logo">
        <span className="logo-dot a" />
        <span className="logo-dot b" />
        DJ <b>MODE</b>
      </div>
      <div className="topbar-mid">
        {!running && <span className="warn">Нет звука: {error ?? "аудиоустройство не открыто"}</span>}
        {running && error && <span className="warn">{error}</span>}
        {running && !error && sandbox && <SandboxBar />}
      </div>
      <div className="topbar-right">
        {running && (
          <span className={`audio-info ${xruns ? "lost" : ""}`} title={xruns ? `Пропусков буфера: ${xruns}` : "Аудио работает"}>
            {(rate / 1000).toFixed(1)} kHz{xruns ? ` · ${xruns} xrun` : ""}
          </span>
        )}
        <span className="cpu" title="Загрузка аудиопотока">
          CPU
          <span className="cpu-bar">
            <span style={{ width: `${pct}%`, background: pct > 70 ? "var(--red)" : pct > 40 ? "var(--yellow)" : "var(--green)" }} />
          </span>
        </span>
        <UpdateButton />
        <RecButton />
        {cast && <CastButton />}
        {announce && <AnnounceButton />}
        {schedule && <ScheduleButton />}
        <VideoButton />
        {decks && <DecksSwitch />}
        <Clock />
        {midi && <MidiButton />}
        <button className="icon-btn" title="Клавиатура" onClick={() => useStore.setState({ helpOpen: true })}>
          ?
        </button>
        <button className="icon-btn" title="Настройки" onClick={() => useStore.setState({ settingsOpen: true })}>
          ⚙
        </button>
      </div>
    </header>
  );
}

/** Opens the controllers window; lit while a controller is connected. */
function MidiButton() {
  const devices = useStore(useShallow((s) => [...s.midiDevices, ...openHid(s.hid)].map((d) => d.name)));
  const names = devices.join(", ");
  return (
    <button
      className={`midi-btn ${devices.length ? "on" : ""}`}
      title={devices.length ? `Контроллеры: ${names}` : "Контроллеры MIDI и HID (не подключены)"}
      onClick={() => useStore.setState({ midiOpen: true })}
    >
      MIDI{devices.length > 1 ? ` ×${devices.length}` : ""}
    </button>
  );
}
