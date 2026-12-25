import { listen } from "@tauri-apps/api/event";
import { open as openFile } from "@tauri-apps/plugin-dialog";
import { useEffect, useRef, useState } from "react";
import { NumberField } from "../components/NumberField";
import { api } from "../lib/api";
import { useStore } from "../lib/store";
import type { SlideSettings } from "../lib/types";
import { useVideoOut } from "./avout";
import { useCamera } from "./camera";
import { setVideo, useVideo } from "./feed";
import { unitName } from "./slides";
import { VideoOut } from "./VideoOut";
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
  const rec = useVideoOut((s) => !!s.status.file);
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
        className={`video-btn ${open ? "on" : ""} ${rec ? "rec" : ""}`}
        onClick={() => setPanel((p) => !p)}
        aria-expanded={panel}
        title={rec ? "Идёт запись видео. Клик — панель, где её остановить" : open ? "Окно видео открыто. Клик — микшер видео" : "Видео: окно для экрана или проектора, переходы, эффекты, караоке, запись"}
      >
        ВИДЕО{rec ? " · REC" : fx ? ` · FX ${fx}` : ""}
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
      <VideoOut />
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
          <option value="slides">Слайды</option>
          <option value="camera">Камера</option>
          <option value="black">Чёрный экран</option>
        </select>
        {(s.source === "cover" || s.source === "visuals") && (
          <select value={s.visual} onChange={(e) => setVideo({ visual: e.target.value })} title={s.source === "cover" ? "Фон вокруг обложки и для треков без неё" : undefined}>
            {v.visuals.map((x) => (
              <option key={x} value={x}>
                {VISUAL_LABELS[x] ?? x}
              </option>
            ))}
          </select>
        )}
      </div>
      {s.source === "camera" && <CameraRow />}
      <SlidesRow />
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
      <label className="video-check" title="Тексты, картинки и клипы поверх трека. Добавляются в меню трека: «Видеоредактор…»">
        <input type="checkbox" checked={s.overlays} onChange={(e) => setVideo({ overlays: e.target.checked })} />
        Надписи и вставки из видеоредактора
      </label>
      {note && <p className="video-note">{note}</p>}
    </div>
  );
}

/** Which camera, by its name; and that it is on must be seen: it films the DJ,
 * too. */
function CameraRow() {
  const camera = useVideo((v) => v.settings.camera ?? "");
  const { on, problem, names } = useCamera();
  return (
    <>
      <div className="video-row">
        <span className="video-label">Камера</span>
        <select value={camera} onChange={(e) => setVideo({ camera: e.target.value })} aria-label="Какая камера">
          <option value="">Камера по умолчанию</option>
          {names.map((n) => (
            <option key={n} value={n}>
              {n}
            </option>
          ))}
          {camera && !names.includes(camera) && (
            <option value={camera}>
              {camera}
              {names.length ? " (не подключена)" : ""}
            </option>
          )}
        </select>
      </div>
      {problem ? (
        <p className="slides-problem">{problem}</p>
      ) : (
        <p className={`video-note camera-state ${on ? "on" : ""}`}>{on ? "● Камера включена. Картинка идёт только на экран и в вашу запись" : "Включаю камеру…"}</p>
      )}
    </>
  );
}

/** Pictures from a folder: over films at a click, or in place of a film for
 * tracks without one. How they change is asked only where they are shown. */
function SlidesRow() {
  const s = useVideo((v) => v.settings.slides);
  const chosen = useVideo((v) => v.settings.source === "slides");
  const { on, count, problem } = useVideo((v) => v.slide);
  const fail = (e: unknown) => useStore.getState().notify(String(e));
  const set = (change: Partial<SlideSettings>) => setVideo({ slides: { ...useVideo.getState().settings.slides, ...change } });
  const pick = async () => {
    const folder = await openFile({ directory: true, multiple: false, title: "Папка со слайдами", defaultPath: s.folder ?? undefined });
    if (typeof folder !== "string") return false;
    await set({ folder });
    return true;
  };
  const toggle = async () => {
    // Nothing to show yet: the first click asks for the folder.
    if (!on && !s.folder && !(await pick())) return;
    api.videoSlides(!on).catch(fail);
  };
  return (
    <>
      <div className="video-row">
        <span className="video-label">Слайды</span>
        <button className={`small ${on ? "on" : ""}`} onClick={toggle} aria-pressed={on} title="Картинки из папки — на экран, и поверх клипов. Текст караоке остаётся сверху">
          {on ? "Убрать слайды" : "Показать слайды"}
        </button>
        {(chosen || on) && s.folder && !problem && <span className="slides-count">Картинок: {count}</span>}
      </div>
      {(chosen || on) && (
        <div className="slides-setup">
          <div className="folder-pick">
            <span title={s.folder ?? undefined}>{s.folder ?? "папка не выбрана"}</span>
            <button className="small" onClick={pick} title="JPG, PNG, WebP, GIF, BMP">
              Папка…
            </button>
          </div>
          {problem && <p className="slides-problem">{problem}</p>}
          <div className="slides-times">
            <span>Менять через</span>
            <NumberField value={s.every} min={s.unit === "bars" ? 1 : 2} max={s.unit === "bars" ? 64 : 600} onChange={(every) => set({ every })} />
            <select value={s.unit} onChange={(e) => set({ unit: e.target.value as SlideSettings["unit"] })} title="Такты считаются по деке, которую слышно громче всех; без сетки или в тишине такт — 2 секунды">
              <option value="secs">{unitName("secs", s.every)}</option>
              <option value="bars">{unitName("bars", s.every)}</option>
            </select>
          </div>
          <div className="slides-times">
            <span>Наплыв</span>
            <NumberField value={s.fade} min={0} max={5} step={0.1} onChange={(fade) => set({ fade })} title="0–5 секунд, не дольше половины показа" />
            <span>с</span>
            <label>
              <input type="checkbox" checked={s.shuffle} onChange={(e) => set({ shuffle: e.target.checked })} />
              Вперемешку
            </label>
          </div>
        </div>
      )}
    </>
  );
}

/** What stands for a tag's word on a narrow deck, on a field of 12 × 12. */
const SIGNS = {
  video: "M3.5 2.2v7.6L10 6z",
  cdg: "M6 1.7a4.3 4.3 0 1 0 0 8.6 4.3 4.3 0 0 0 0-8.6zM6 5.4v1.2",
  lyrics: "M1.8 3h8.4M1.8 6h8.4M1.8 9h5",
  overlays: "M1.5 1.8h6.2v5H1.5zM4.6 10.2h5.9V4.8",
};
const tagWord = (sign: keyof typeof SIGNS, word: string) => (
  <>
    <svg viewBox="0 0 12 12" width="11" height="11" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" aria-hidden="true">
      <path d={SIGNS[sign]} />
    </svg>
    <span>{word}</span>
  </>
);

/** Small tags on a deck: what its file shows besides the sound. */
export function MediaTags({ deck, trackId }: { deck: number; trackId: number | null }) {
  const m = useVideo((s) => s.media[deck]);
  const overlays = useVideo((s) => (s.overlays[deck]?.trackId === trackId ? s.overlays[deck].overlays.length : 0));
  const shown = useVideo((s) => s.settings.overlays);
  if (!m || trackId == null || m.trackId !== trackId) return null;
  const timed = !!m.lyrics && /\[\d{1,3}:\d{1,2}/.test(m.lyrics);
  const editLyrics = () => useStore.setState({ editing: { kind: "lyrics", path: m.path } });
  const editVideo = () => useStore.setState({ editing: { kind: "video", path: m.path } });
  return (
    <>
      {m.video && (
        <span className="media-tag" title="Видеофайл: картинка идёт в окно видео">
          {tagWord("video", "ВИДЕО")}
        </span>
      )}
      {m.cdg && (
        <span className="media-tag" title={`Караоке-графика CD+G: ${m.cdg}`}>
          {tagWord("cdg", "CD+G")}
        </span>
      )}
      {m.lyrics && (
        <button className={`media-tag ${timed ? "" : "untimed"}`} onClick={editLyrics} aria-label="Текст песни" title={timed ? "Текст песни с таймингом: идёт в окно видео и на экран певца. Щелчок — редактор текста" : "Текст песни без времени строк: щёлкните, чтобы расставить время"}>
          {tagWord("lyrics", "ТЕКСТ")}
        </button>
      )}
      {overlays > 0 && (
        <button
          className={`media-tag ${shown ? "" : "untimed"}`}
          onClick={editVideo}
          aria-label="Вставки"
          title={shown ? `Надписи, картинки и клипы поверх трека: ${overlays}. Идут в окно видео. Щелчок — видеоредактор` : "Надписи и вставки выключены в панели «Видео». Щелчок — видеоредактор"}
        >
          {tagWord("overlays", "ВСТАВКИ")}
        </button>
      )}
    </>
  );
}
