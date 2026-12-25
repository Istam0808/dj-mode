import { useEffect } from "react";
import { formatBytes, formatDuration } from "../lib/format";
import { cannotRecord, checkEncoder, setVideoOut, SIZES, startVideoOut, stopVideoOut, useVideoOut } from "./avout";

/** In the panel «Видео»: the picture with the hall's sound into a file. */
export function VideoOut() {
  const { settings, status, sizes, busy } = useVideoOut();
  useEffect(() => void checkEncoder(), []);
  const { file } = status;
  const none = sizes?.length === 0;
  return (
    <div className="vout">
      <div className="video-row">
        <span className="video-label">Запись</span>
        {file ? (
          <button className="small vout-stop" onClick={() => stopVideoOut("file")} disabled={busy} title={`${file.folder}/${file.name}`}>
            ■ Остановить · {formatDuration(file.secs)} · {formatBytes(file.bytes)}
          </button>
        ) : (
          <button
            className="small vout-start"
            onClick={() => startVideoOut("file")}
            disabled={busy || !sizes?.length}
            title="То, что на экране, со звуком зала — в файл MP4 в папке записей. Окно видео открывать не нужно"
          >
            <span className="rec-dot" /> Записать видео
          </button>
        )}
      </div>
      <div className="video-row" title={file ? "Сменить можно после остановки записи" : undefined}>
        <span className="video-label">Кадр</span>
        <div className="seg">
          {SIZES.map((size) => (
            <button key={size} className={settings.size === size ? "on" : ""} disabled={!!file || !sizes?.includes(size)} aria-pressed={settings.size === size} onClick={() => setVideoOut({ size })}>
              {size === 720 ? "1280×720" : "1920×1080"}
            </button>
          ))}
        </div>
      </div>
      {!none && (
        <label className="video-check">
          <input type="checkbox" checked={settings.microphone} disabled={!!file} onChange={(e) => setVideoOut({ microphone: e.target.checked })} />
          Подмешивать микрофон
        </label>
      )}
      {none && <p className="video-note">{cannotRecord}</p>}
      {file && (status.note ? <p className="slides-problem">{status.note}</p> : <p className="video-note">Не сворачивайте окно DJ Mode: картинка пойдёт рывками</p>)}
    </div>
  );
}
