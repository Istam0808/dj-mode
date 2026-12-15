import { useEffect, useState } from "react";
import { useStore } from "../lib/store";

function Clock() {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const t = window.setInterval(() => setNow(new Date()), 1000);
    return () => window.clearInterval(t);
  }, []);
  return <span className="clock">{now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</span>;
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
        <Clock />
        <button className="icon-btn" title="Горячие клавиши" onClick={() => useStore.setState({ helpOpen: true })}>
          ?
        </button>
        <button className="icon-btn" title="Настройки звука" onClick={() => useStore.setState({ settingsOpen: true })}>
          ⚙
        </button>
      </div>
    </header>
  );
}
