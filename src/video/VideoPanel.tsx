import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { useStore } from "../lib/store";
import { setVideo, useVideo } from "./feed";
import { VideoStage } from "./VideoStage";

const TRANSITION_LABELS: Record<string, string> = {
  fade: "Наплыв",
  wipe: "Шторка",
  slide: "Сдвиг",
  blinds: "Жалюзи",
  pixelate: "Пиксели",
  dissolve: "Растворение",
  zoom: "Зум",
  iris: "Диафрагма",
};
const FX_LABELS: Record<string, string> = {
  negative: "Негатив",
  mono: "Ч/б",
  blur: "Размытие",
  strobe: "Строб",
  shake: "Тряска",
  boom: "Удар",
  mirror: "Зеркало",
};
const VISUAL_LABELS: Record<string, string> = { rings: "Кольца", tunnel: "Тоннель", bars: "Полосы" };

/** The top bar's ВИДЕО button: the output window, a preview and the
 * video mixer. */
export function VideoButton() {
  const open = useVideo((s) => s.open);
  const fx = useVideo((s) => s.settings.fx.length);
  const [panel, setPanel] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!panel) return;
    const away = (e: MouseEvent) => {
      if (!box.current?.contains(e.target as Node)) setPanel(false);
    };
    window.addEventListener("mousedown", away);
    return () => window.removeEventListener("mousedown", away);
  }, [panel]);
  return (
    <div className="video-wrap" ref={box}>
      <button
        className={`video-btn ${open ? "on" : ""}`}
        onClick={() => setPanel((p) => !p)}
        aria-expanded={panel}
        title={open ? "Окно видео открыто. Клик — микшер видео" : "Видео: окно для экрана или проектора, переходы, эффекты, караоке"}
      >
        ВИДЕО{fx ? ` · FX ${fx}` : ""}
      </button>
      {panel && <VideoPanel />}
    </div>
  );
}

function VideoPanel() {
  const v = useVideo();
  const s = v.settings;
  const notify = useStore((st) => st.notify);
  const [note, setNote] = useState<string | null>(null);
  useEffect(() => {
    const off = listen<string>("video-note", (e) => setNote(e.payload));
    return () => {
      off.then((u) => u());
    };
  }, []);
  const toggleWindow = () => api.videoWindow(!v.open).catch((e) => notify(String(e)));
  const toggleSinger = () => api.videoWindow(!v.singerOpen, "singer").catch((e) => notify(String(e)));
  const fx = (name: string) => setVideo({ fx: s.fx.includes(name) ? s.fx.filter((f) => f !== name) : [...s.fx, name] });
  return (
    <div className="video-panel">
      <div className="video-panel-head">
        <b>Видео</b>
        <span className="spacer" />
        {v.open && (
          <button className="small" onClick={() => api.videoFullscreen()} title="Окно видео во весь экран (на том мониторе, где оно стоит)">
            ⛶ Весь экран
          </button>
        )}
        <button className={`small ${v.singerOpen ? "on" : ""}`} onClick={toggleSinger} title="Второе окно только с текстом песни — для монитора перед певцом">
          🎤 Экран певца
        </button>
        <button className={`small ${v.open ? "" : "primary"}`} onClick={toggleWindow}>
          {v.open ? "Закрыть окно" : "Открыть окно"}
        </button>
      </div>
      <div className="video-preview">
        <VideoStage preview />
      </div>
      <div className="video-row">
        <span className="video-label">Микс</span>
        <div className="seg">
          <button className={s.mix === "audio" ? "on" : ""} onClick={() => setVideo({ mix: "audio" })} title="Картинка следует за звуком: что слышно, то и видно">
            По звуку
          </button>
          <button className={s.mix === "manual" ? "on" : ""} onClick={() => setVideo({ mix: "manual" })} title="Свой видеокроссфейдер">
            Вручную
          </button>
        </div>
      </div>
      {s.mix === "manual" && (
        <div className="video-row">
          <span className="video-label">A · C</span>
          <input
            type="range"
            min={0}
            max={1000}
            value={Math.round(v.manual * 1000)}
            onChange={(e) => api.videoMix(Number(e.target.value) / 1000)}
            onDoubleClick={() => api.videoMix(0.5)}
            title="Видеокроссфейдер: левая сторона (A, C) — правая (B, D)"
            className="video-fader"
          />
          <span className="video-label">B · D</span>
          <button className="small" onClick={() => api.videoTransition()} title="Перейти на другую сторону за 2 секунды">
            Переход ⇄
          </button>
        </div>
      )}
      <div className="video-row">
        <span className="video-label">Переход</span>
        <select value={s.transition} onChange={(e) => setVideo({ transition: e.target.value })}>
          {v.transitions.map((t) => (
            <option key={t} value={t}>
              {TRANSITION_LABELS[t] ?? t}
            </option>
          ))}
        </select>
      </div>
      <div className="video-row wrap">
        <span className="video-label">Эффекты</span>
        {v.effects.map((f) => (
          <button key={f} className={`chip ${s.fx.includes(f) ? "on" : ""}`} onClick={() => fx(f)} aria-pressed={s.fx.includes(f)}>
            {FX_LABELS[f] ?? f}
          </button>
        ))}
      </div>
      <div className="video-row">
        <span className="video-label" title="Что показывать, когда у трека нет видео">
          Без видео
        </span>
        <select value={s.source} onChange={(e) => setVideo({ source: e.target.value as typeof s.source })}>
          <option value="cover">Обложка</option>
          <option value="visuals">Визуализация</option>
          <option value="black">Чёрный экран</option>
        </select>
        {s.source !== "black" && (
          <select value={s.visual} onChange={(e) => setVideo({ visual: e.target.value })} title={s.source === "cover" ? "Фон вокруг обложки и для треков без неё" : undefined}>
            {v.visuals.map((x) => (
              <option key={x} value={x}>
                {VISUAL_LABELS[x] ?? x}
              </option>
            ))}
          </select>
        )}
      </div>
      <label className="video-check">
        <input type="checkbox" checked={s.lyrics} onChange={(e) => setVideo({ lyrics: e.target.checked })} />
        Караоке: текст песни (.lrc рядом с файлом или в тегах) и графика CD+G (.cdg)
      </label>
      <label className="video-check">
        <input type="checkbox" checked={s.titles} onChange={(e) => setVideo({ titles: e.target.checked })} />
        Исполнитель и название, когда трек выходит на экран
      </label>
      <label className="video-check">
        <input type="checkbox" checked={s.singers} onChange={(e) => setVideo({ singers: e.target.checked })} />
        Караоке: следующие певцы на экране между песнями
      </label>
      {note && <p className="video-note">{note}</p>}
    </div>
  );
}

/** Small tags on a deck: what its file shows besides the sound. */
export function MediaTags({ deck, trackId }: { deck: number; trackId: number | null }) {
  const m = useVideo((s) => s.media[deck]);
  if (!m || trackId == null || m.trackId !== trackId) return null;
  const timed = !!m.lyrics && /\[\d{1,3}:\d{1,2}/.test(m.lyrics);
  const editLyrics = () => useStore.setState({ editing: { kind: "lyrics", path: m.path } });
  return (
    <>
      {m.video && (
        <span className="media-tag" title="Видеофайл: картинка идёт в окно видео">
          ВИДЕО
        </span>
      )}
      {m.cdg && (
        <span className="media-tag" title={`Караоке-графика CD+G: ${m.cdg}`}>
          CD+G
        </span>
      )}
      {m.lyrics && (
        <button className={`media-tag ${timed ? "" : "untimed"}`} onClick={editLyrics} title={timed ? "Текст песни с таймингом: идёт в окно видео и на экран певца. Щелчок — редактор текста" : "Текст песни без времени строк: щёлкните, чтобы расставить время"}>
          ТЕКСТ
        </button>
      )}
    </>
  );
}
