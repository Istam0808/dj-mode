import { useEffect, useState } from "react";
import { api } from "../lib/api";
import { fileStamp, formatBytes, formatDuration } from "../lib/format";
import { useStore } from "../lib/store";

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

function Clock() {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const t = window.setInterval(() => setNow(new Date()), 1000);
    return () => window.clearInterval(t);
  }, []);
  return <span className="clock">{now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</span>;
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
      </div>
      <div className="topbar-right">
        {running && (
          <span className="audio-info" title={xruns ? `Пропусков буфера: ${xruns}` : "Аудио работает"}>
            {(rate / 1000).toFixed(1)} kHz{xruns ? ` · ${xruns} xrun` : ""}
          </span>
        )}
        <span className="cpu" title="Загрузка аудиопотока">
          CPU
          <span className="cpu-bar">
            <span style={{ width: `${pct}%`, background: pct > 70 ? "#ff4d5e" : pct > 40 ? "#ffc23d" : "#3ee08f" }} />
          </span>
        </span>
        <RecButton />
        <DecksSwitch />
        <Clock />
        <MidiButton />
        <button className="icon-btn" title="Клавиатура" onClick={() => useStore.setState({ helpOpen: true })}>
          ?
        </button>
        <button className="icon-btn" title="Настройки звука и записи" onClick={() => useStore.setState({ settingsOpen: true })}>
          ⚙
        </button>
      </div>
    </header>
  );
}

/** Opens the controllers window; lit while a MIDI device is connected. */
function MidiButton() {
  const devices = useStore((s) => s.midiDevices);
  const names = devices.map((d) => d.name).join(", ");
  return (
    <button
      className={`midi-btn ${devices.length ? "on" : ""}`}
      title={devices.length ? `MIDI: ${names}` : "MIDI-контроллеры (не подключены)"}
      onClick={() => useStore.setState({ midiOpen: true })}
    >
      MIDI{devices.length > 1 ? ` ×${devices.length}` : ""}
    </button>
  );
}
