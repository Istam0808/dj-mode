import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { DECK_COLORS, DECK_NAMES, externalOutputs, useStore } from "../lib/store";
import { UpdateSection } from "./UpdateBanner";
import type {
  AudioConfig,
  CastFormat,
  CastSettings,
  CastTarget,
  DeviceInfo,
  RecordFormat,
  RecordQuality,
  RecordSettings,
  Routing,
  StemsMode,
  StreamInfo,
  TimecodeConfig,
  TimecodeDeck,
  TimecodeStatus,
} from "../lib/types";

const FORMAT_LABELS: Record<RecordFormat, string> = {
  flac: "FLAC — без потерь, вдвое меньше",
  wav: "WAV — без потерь",
  mp3: "MP3 — кодер Windows",
  aac: "AAC (.m4a) — кодер системы",
  ogg: "OGG Vorbis",
};

const KBPS: Record<RecordFormat, Record<RecordQuality, number>> = {
  flac: { low: 0, mid: 0, high: 0 },
  wav: { low: 0, mid: 0, high: 0 },
  mp3: { low: 128, mid: 192, high: 320 },
  aac: { low: 128, mid: 192, high: 256 },
  ogg: { low: 112, mid: 160, high: 224 },
};

const BUFFERS = [64, 128, 256, 512, 1024, 2048];

const ROUTINGS: { id: Routing; label: string; hint: string }[] = [
  { id: "master", label: "Только колонки", hint: "Мастер на выходах 1–2" },
  { id: "masterHeadphones", label: "Колонки + наушники", hint: "Мастер на 1–2, наушники на 3–4 (контроллер или 4-канальная карта)" },
  { id: "splitMono", label: "Сплит-кабель (моно)", hint: "Левый канал — мастер, правый — наушники (Y-кабель)" },
  {
    id: "externalMixer",
    label: "Внешний микшер",
    hint: "Дека A на выходах 1–2, дека B на 3–4, C на 5–6, D на 7–8 (сколько выходов есть у карты) — до фейдеров и кроссфейдера: сводите на своём микшере, наушники — тоже на нём. EQ и эффекты дек работают. Сэмплер без своей деки — на 1–2. Запись микса пишет микс программы.",
  },
];

const FOUR_CHANNELS: Routing[] = ["masterHeadphones", "externalMixer"];

export function Settings() {
  const open = useStore((s) => s.settingsOpen);
  const [devices, setDevices] = useState<DeviceInfo[]>([]);
  const [config, setConfig] = useState<AudioConfig | null>(null);
  const [stream, setStream] = useState<StreamInfo | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setError(null);
    api.audioDevices().then(setDevices).catch((e) => setError(String(e)));
    api.audioStatus().then((s) => {
      setConfig(s.config);
      setStream(s.stream);
    });
  }, [open]);

  if (!open || !config) return null;
  const close = () => useStore.setState({ settingsOpen: false });
  const device = devices.find((d) => d.name === (config.device ?? stream?.device)) ?? devices.find((d) => d.isDefault);
  const rates = device?.sampleRates ?? [];
  const latency = stream?.bufferSize ? ((stream.bufferSize / stream.sampleRate) * 1000).toFixed(1) : null;

  const apply = async () => {
    setBusy(true);
    setError(null);
    try {
      const stream = await api.audioApply(config);
      setStream(stream);
      useStore.setState({ externalMixer: externalOutputs({ config, stream }) });
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && close()}>
      <div className="modal">
        <header>
          <h2>Настройки звука и записи</h2>
          <button className="icon-btn" onClick={close}>
            ×
          </button>
        </header>

        <label>
          Устройство вывода
          <select
            value={config.device ?? ""}
            onChange={(e) => setConfig({ ...config, device: e.target.value || null, sampleRate: null })}
          >
            <option value="">Системное по умолчанию</option>
            {devices.map((d) => (
              <option key={d.name} value={d.name}>
                {d.name} ({d.maxChannels} кан.)
              </option>
            ))}
          </select>
        </label>

        <label>
          Схема подключения
          <select value={config.routing} onChange={(e) => setConfig({ ...config, routing: e.target.value as Routing })}>
            {ROUTINGS.map((r) => (
              <option key={r.id} value={r.id} disabled={FOUR_CHANNELS.includes(r.id) && (device?.maxChannels ?? 2) < 4}>
                {r.label}
              </option>
            ))}
          </select>
          <small>{ROUTINGS.find((r) => r.id === config.routing)?.hint}</small>
        </label>

        <div className="row2">
          <label>
            Частота
            <select
              value={config.sampleRate ?? ""}
              onChange={(e) => setConfig({ ...config, sampleRate: e.target.value ? Number(e.target.value) : null })}
            >
              <option value="">Авто</option>
              {rates.map((r) => (
                <option key={r} value={r}>
                  {(r / 1000).toFixed(1)} kHz
                </option>
              ))}
            </select>
          </label>
          <label>
            Буфер
            <select
              value={config.bufferSize ?? ""}
              onChange={(e) => setConfig({ ...config, bufferSize: e.target.value ? Number(e.target.value) : null })}
            >
              <option value="">Авто</option>
              {BUFFERS.map((b) => (
                <option key={b} value={b}>
                  {b} сэмплов
                </option>
              ))}
            </select>
            <small>Меньше — ниже задержка, но выше нагрузка</small>
          </label>
        </div>

        {stream && (
          <p className="stream-info">
            Сейчас: {stream.device} · {(stream.sampleRate / 1000).toFixed(1)} kHz · {stream.channels} кан.
            {latency && ` · буфер ${stream.bufferSize} (${latency} мс)`}
          </p>
        )}
        {error && <p className="error">{error}</p>}

        <TimecodeSection />

        <StemsSection />

        <RecordSection />

        <BroadcastSection />

        <UpdateSection />

        <footer>
          <button className="small" onClick={close}>
            Закрыть
          </button>
          <button className="small primary" onClick={apply} disabled={busy}>
            {busy ? "Применяю…" : "Применить"}
          </button>
        </footer>
      </div>
    </div>
  );
}

const CAST_FORMATS: Record<CastFormat, string> = {
  ogg: "Ogg Vorbis",
  aac: "AAC — кодер системы",
  mp3: "MP3 — кодер Windows",
};

const CAST_TARGETS: { id: CastTarget; label: string }[] = [
  { id: "direct", label: "Напрямую — слушатели подключаются к этому компьютеру" },
  { id: "icecast", label: "Радиосервер Icecast" },
  { id: "shoutcast", label: "Радиосервер Shoutcast" },
];

const STEMS_MODES: { id: StemsMode; label: string }[] = [
  { id: "load", label: "Готовить сразу при загрузке трека" },
  { id: "demand", label: "Готовить, когда стем впервые выключают" },
  { id: "off", label: "Выключены" },
];

/** When tracks are split into stems; saved at once. */
function StemsSection() {
  const mode = useStore((s) => s.stemsMode);
  const change = (m: StemsMode) => {
    useStore.setState({ stemsMode: m });
    api.stemsSetMode(m).catch((e) => useStore.getState().notify(String(e)));
  };
  return (
    <section className="record-settings">
      <h3>Стемы</h3>
      <label>
        Вокал, мелодия, бас, бочка и хэт по отдельности
        <select value={mode} onChange={(e) => change(e.target.value as StemsMode)}>
          {STEMS_MODES.map((m) => (
            <option key={m.id} value={m.id}>
              {m.label}
            </option>
          ))}
        </select>
      </label>
      <p className="hint">
        Трек делится по спектру прямо на компьютере: пара секунд на трек, около 40 МБ памяти на минуту звука. Это не нейросеть: в
        вокале остаётся часть того, что звучит по центру вместе с голосом.
      </p>
    </section>
  );
}

/** Broadcast options; saved as soon as they change, used at the next start. */
function BroadcastSection() {
  const [view, setView] = useState<{ settings: CastSettings; formats: CastFormat[]; lan: string | null } | null>(null);
  const live = useStore((s) => s.cast.live);
  useEffect(() => {
    api.broadcastSettings().then(setView, console.warn);
  }, []);
  if (!view) return null;
  const s = view.settings;
  const change = (patch: Partial<CastSettings>) => {
    const settings = { ...s, ...patch };
    // Shoutcast takes no Ogg.
    if (settings.target === "shoutcast" && settings.format === "ogg") {
      const other = view.formats.find((f) => f !== "ogg");
      if (other) settings.format = other;
    }
    setView({ ...view, settings });
    api.setBroadcastSettings(settings).catch((e) => useStore.getState().notify(String(e)));
  };
  const text = (key: keyof CastSettings, label: string, placeholder = "", type = "text") => (
    <label>
      {label}
      <input type={type} value={String(s[key] ?? "")} placeholder={placeholder} spellCheck={false} onChange={(e) => change({ [key]: e.target.value } as Partial<CastSettings>)} />
    </label>
  );
  const num = (key: "port" | "serverPort" | "streamId", label: string) => (
    <label>
      {label}
      <input type="number" min={1} max={65535} value={s[key]} onChange={(e) => change({ [key]: Math.max(0, Math.min(65535, Math.round(Number(e.target.value) || 0))) })} />
    </label>
  );
  const server = s.target !== "direct";
  const formats = view.formats.filter((f) => !(s.target === "shoutcast" && f === "ogg"));
  return (
    <section className="record-settings cast-settings">
      <h3>Трансляция</h3>
      {live && <p className="hint">Идёт трансляция: изменения вступят в силу со следующего запуска.</p>}
      <label>
        Куда
        <select value={s.target} onChange={(e) => change({ target: e.target.value as CastTarget })}>
          {CAST_TARGETS.map((t) => (
            <option key={t.id} value={t.id}>
              {t.label}
            </option>
          ))}
        </select>
      </label>
      <div className="row2">
        <label>
          Формат
          <select value={s.format} onChange={(e) => change({ format: e.target.value as CastFormat })}>
            {formats.map((f) => (
              <option key={f} value={f}>
                {CAST_FORMATS[f]}
              </option>
            ))}
          </select>
        </label>
        <label>
          Битрейт
          <select value={s.kbps} onChange={(e) => change({ kbps: Number(e.target.value) })}>
            {[64, 96, 128, 160, 192, 256, 320].map((k) => (
              <option key={k} value={k}>
                {k} кбит/с{k === 128 ? " — обычно" : ""}
              </option>
            ))}
          </select>
        </label>
      </div>
      {s.target === "shoutcast" && formats.length === 0 && <p className="error">Shoutcast принимает AAC или MP3, а их кодеров на этой системе нет.</p>}
      {!server && (
        <>
          {num("port", "Порт для слушателей")}
          <p className="hint">
            Слушатели в той же сети откроют <code>http://{view.lan ?? "адрес-компьютера"}:{s.port}/</code> в браузере (или в плеере — <code>/stream</code>). Из интернета —
            нужен проброс порта {s.port} на роутере. Система может спросить, разрешить ли входящие подключения.
          </p>
        </>
      )}
      {server && (
        <>
          <div className="row2">
            {text("host", "Адрес сервера", "radio.example.com")}
            {num("serverPort", "Порт")}
          </div>
          {s.target === "icecast" ? (
            <div className="row2">
              {text("mount", "Точка монтирования", "/live")}
              {text("user", "Пользователь", "source")}
            </div>
          ) : (
            num("streamId", "Номер потока (Shoutcast 2)")
          )}
          {text("password", "Пароль источника", "", "password")}
          <p className="hint">Пароль хранится в файле настроек на этом компьютере.{s.target === "shoutcast" ? " Программа подключается к следующему порту (порт + 1), как принято у Shoutcast." : ""}</p>
        </>
      )}
      <div className="row2">
        {text("name", "Название эфира", "DJ Mode")}
        {text("genre", "Жанр", "House")}
      </div>
      {server && (
        <div className="row2">
          {text("description", "Описание")}
          {text("url", "Сайт", "https://")}
        </div>
      )}
      <label className="check">
        <input type="checkbox" checked={s.titles} onChange={(e) => change({ titles: e.target.checked })} />
        Передавать названия треков
      </label>
      {server && (
        <label className="check">
          <input type="checkbox" checked={s.public} onChange={(e) => change({ public: e.target.checked })} />
          Показывать эфир в открытом каталоге сервера
        </label>
      )}
      <label className="check" title="Вход по умолчанию в системе: встроенный микрофон, гарнитура или линейный вход звуковой карты">
        <input type="checkbox" checked={s.microphone} onChange={(e) => change({ microphone: e.target.checked })} />
        Подмешивать микрофон в эфир
      </label>
    </section>
  );
}

/** Recording options; saved as soon as they change. */
function RecordSection() {
  const [view, setView] = useState<{ settings: RecordSettings; defaultFolder: string; formats: RecordFormat[] } | null>(null);
  const recording = useStore((s) => s.record.recording);
  useEffect(() => {
    api.recordSettings().then(setView, console.warn);
  }, []);
  if (!view) return null;
  const s = view.settings;
  const change = (patch: Partial<RecordSettings>) => {
    const settings = { ...s, ...patch };
    setView({ ...view, settings });
    useStore.setState({ recordAutoStart: settings.autoStart });
    api.setRecordSettings(settings).catch((e) => useStore.getState().notify(String(e)));
  };
  const choose = async () => {
    const dir = await open({ directory: true, multiple: false, title: "Папка для записей" });
    if (typeof dir === "string") change({ folder: dir });
  };
  return (
    <section className="record-settings">
      <h3>Запись микса</h3>
      <div className="row2">
        <label>
          Формат
          <select value={s.format} onChange={(e) => change({ format: e.target.value as RecordFormat })}>
            {view.formats.map((f) => (
              <option key={f} value={f}>
                {FORMAT_LABELS[f]}
              </option>
            ))}
          </select>
        </label>
        {s.format === "wav" || s.format === "flac" ? (
          <label>
            Разрядность
            <select value={s.bits} onChange={(e) => change({ bits: Number(e.target.value) as 16 | 24 })}>
              <option value={24}>24 бит</option>
              <option value={16}>16 бит (как CD)</option>
            </select>
          </label>
        ) : (
          <label>
            Качество
            <select value={s.quality} onChange={(e) => change({ quality: e.target.value as RecordQuality })}>
              {(["high", "mid", "low"] as const).map((q) => (
                <option key={q} value={q}>
                  {{ high: "Высокое", mid: "Среднее", low: "Экономное" }[q]} — {s.format === "ogg" ? "≈" : ""}
                  {KBPS[s.format][q]} кбит/с
                </option>
              ))}
            </select>
          </label>
        )}
      </div>
      <label>
        Папка
        <div className="folder-pick">
          <span title={s.folder ?? view.defaultFolder}>
            <bdi dir="ltr">{s.folder ?? view.defaultFolder}</bdi>
          </span>
          <button className="small" onClick={choose}>
            Выбрать…
          </button>
          {s.folder && (
            <button className="small" onClick={() => change({ folder: null })} title={view.defaultFolder}>
              По умолчанию
            </button>
          )}
        </div>
      </label>
      <label>
        Что писать
        <select value={s.source} onChange={(e) => change({ source: e.target.value as RecordSettings["source"] })}>
          <option value="master">Мастер — то, что слышит зал</option>
          <option value="headphones">Наушники — то, что слышите вы</option>
        </select>
      </label>
      <label className="check">
        <input type="checkbox" checked={s.waitForSound} onChange={(e) => change({ waitForSound: e.target.checked })} />
        Начинать файл с первого звука
      </label>
      <label className="check" title="Вход по умолчанию в системе: встроенный микрофон, гарнитура или линейный вход звуковой карты">
        <input type="checkbox" checked={s.microphone} onChange={(e) => change({ microphone: e.target.checked })} />
        Подмешивать микрофон в запись
      </label>
      <label className="check">
        <input type="checkbox" checked={s.autoStart} onChange={(e) => change({ autoStart: e.target.checked })} />
        Автозапуск: начинать запись, когда заиграет музыка
      </label>
      <label className="check" title="Файл режется там, где трек вступил; треклист .cue связывает файлы">
        <input type="checkbox" checked={s.split} onChange={(e) => change({ split: e.target.checked })} />
        Отдельный файл на каждый трек
      </label>
      <label className="check">
        <input type="checkbox" checked={s.tracklist} onChange={(e) => change({ tracklist: e.target.checked })} />
        Треклист рядом с записью (.cue и .txt)
      </label>
      {(s.format === "aac" || s.format === "mp3") && (
        <small>AAC и MP3 пишет кодер системы на 44,1 или 48 кГц (звук на других частотах пересчитывается). Если программа закроется аварийно, такой файл может не открыться — для долгих сетов надёжнее FLAC.</small>
      )}
      {recording && <small>Изменения подействуют со следующей записи.</small>}
    </section>
  );
}

/** The record's speed as the deck shows its pitch. */
function speedText(s: number) {
  if (Math.abs(s) < 0.02) return "стоит";
  if (s < 0) return `назад ${Math.abs(s).toFixed(2)}×`;
  const p = (s - 1) * 100;
  return `${p >= 0 ? "+" : "−"}${Math.abs(p).toFixed(1)}%`;
}

/** Tones of common control records at 33⅓ rpm. */
const TONES: { hz: number; label: string }[] = [
  { hz: 1000, label: "1 кГц — Serato, Rekordbox" },
  { hz: 2000, label: "2 кГц — Traktor" },
  { hz: 1300, label: "1,3 кГц — MixVibes" },
];

/** Timecode vinyl: applied as soon as something changes. */
function TimecodeSection() {
  const [devices, setDevices] = useState<DeviceInfo[]>([]);
  const [view, setView] = useState<TimecodeStatus | null>(null);
  const [busy, setBusy] = useState<number | null>(null);
  const [note, setNote] = useState<{ text: string; bad: boolean } | null>(null);
  useEffect(() => {
    api.timecodeDevices().then(setDevices, console.warn);
    api.timecodeStatus().then(setView, console.warn);
  }, []);
  if (!view) return null;
  const config = view.config;
  const device = devices.find((d) => d.name === config.device) ?? devices.find((d) => d.isDefault);
  const pairs = Math.floor((device?.maxChannels ?? 2) / 2);
  const apply = async (next: TimecodeConfig) => {
    setView({ ...view, config: next, error: null });
    setNote(null);
    try {
      const info = await api.timecodeApply(next);
      setView({ config: next, info, error: null });
    } catch (e) {
      setView({ config: next, info: null, error: String(e) });
    }
  };
  const setDeck = (i: number, patch: Partial<TimecodeDeck>) => apply({ ...config, decks: config.decks.map((d, j) => (j === i ? { ...d, ...patch } : d)) });
  const calibrate = async (i: number) => {
    setBusy(i);
    setNote(null);
    try {
      const d = await api.timecodeCalibrate(i);
      setView({ ...view, config: { ...config, decks: config.decks.map((x, j) => (j === i ? d : x)) } });
      setNote({ text: `Дека ${i === 0 ? "A" : "B"}: тон ${d.tone.toFixed(1)} Гц при 33⅓${d.reverse ? ", каналы наоборот — учтено" : ""}`, bad: false });
    } catch (e) {
      setNote({ text: String(e), bad: true });
    } finally {
      setBusy(null);
    }
  };
  return (
    <section className="record-settings timecode-settings">
      <h3>Таймкод (DVS)</h3>
      <label>
        Вход
        <select value={config.device ?? ""} onChange={(e) => apply({ ...config, device: e.target.value || null })}>
          <option value="">Системный по умолчанию</option>
          {devices.map((d) => (
            <option key={d.name} value={d.name}>
              {d.name} ({d.maxChannels} кан.)
            </option>
          ))}
        </select>
      </label>
      {config.decks.map((d, i) => (
        <TimecodeRow key={i} deck={i} d={d} pairs={pairs} busy={busy} onChange={(p) => setDeck(i, p)} onCalibrate={() => calibrate(i)} />
      ))}
      {pairs === 0 && <p className="error">У этого входа один канал, а таймкоду нужна стерео-пара: выберите звуковую карту с входами для вертушек.</p>}
      {view.info && (
        <p className="stream-info">
          Слушаю: {view.info.device} · {(view.info.sampleRate / 1000).toFixed(1)} kHz · {view.info.channels} кан.
        </p>
      )}
      {view.error && <p className="error">{view.error}</p>}
      {note && <p className={note.bad ? "error" : "stream-info"}>{note.text}</p>}
      <small className="hint">
        Пластинка играет деку: скорость и направление берутся с неё, кнопки Play и темп не нужны. Игла в другом месте пластинки ничего не меняет
        (относительный режим). Если скорость не та — запустите пластинку на 0 % и нажмите «Калибровать».
      </small>
    </section>
  );
}

function TimecodeRow({
  deck,
  d,
  pairs,
  busy,
  onChange,
  onCalibrate,
}: {
  deck: number;
  d: TimecodeDeck;
  pairs: number;
  busy: number | null;
  onChange(p: Partial<TimecodeDeck>): void;
  onCalibrate(): void;
}) {
  const speed = useStore((s) => s.status?.decks[deck]?.timecode ?? null);
  const level = useStore((s) => s.status?.decks[deck]?.timecodeLevel ?? 0);
  const preset = TONES.find((t) => t.hz === d.tone);
  return (
    <div className="timecode-row">
      <b style={{ color: DECK_COLORS[deck] }}>{DECK_NAMES[deck]}</b>
      <select value={d.input ?? ""} onChange={(e) => onChange({ input: e.target.value === "" ? null : Number(e.target.value) })} title="Входы, к которым подключена вертушка">
        <option value="">Выкл</option>
        {Array.from({ length: pairs }, (_, p) => (
          <option key={p} value={p * 2}>
            Входы {p * 2 + 1}–{p * 2 + 2}
          </option>
        ))}
      </select>
      <select value={preset ? d.tone : "own"} onChange={(e) => e.target.value !== "own" && onChange({ tone: Number(e.target.value), reverse: false })} title="Пластинка">
        {TONES.map((t) => (
          <option key={t.hz} value={t.hz}>
            {t.label}
          </option>
        ))}
        {!preset && <option value="own">Своя: {d.tone.toFixed(1)} Гц</option>}
      </select>
      <select value={d.rpm45 ? "45" : "33"} onChange={(e) => onChange({ rpm45: e.target.value === "45" })} title="Скорость вертушки">
        <option value="33">33</option>
        <option value="45">45</option>
      </select>
      <span className="timecode-live" title="Уровень сигнала с пластинки и её скорость">
        <span className="timecode-level">
          <span style={{ width: `${Math.min(100, Math.sqrt(level) * 100)}%` }} className={level > 0.01 ? "on" : ""} />
        </span>
        {d.input === null || speed === null ? "" : level > 0.01 ? speedText(speed) : "нет сигнала"}
      </span>
      <button className="small" disabled={d.input === null || busy !== null} onClick={onCalibrate} title="Пластинка должна играть вперёд на 0 %">
        {busy === deck ? "Слушаю…" : "Калибровать"}
      </button>
    </div>
  );
}
