import { useEffect, useState } from "react";
import { open, save } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { DECK_COLORS, DECK_NAMES, externalOutputs, useStore } from "../lib/store";
import { codeText, hasCode, learningText, liveText, modeOf, NEEDS_CODE, TIMECODE_MODES } from "../lib/timecodeInfo";
import { deckName, learnRecord, patchTimecode, switchRecord, useTimecode } from "../lib/timecodeLearn";
import { LookSection } from "./LookSection";
import { NeuralSection } from "./NeuralSection";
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
  TimecodeMode,
  TimecodeStatus,
} from "../lib/types";

const FORMAT_LABELS: Record<RecordFormat, string> = {
  flac: "FLAC — без потерь, вдвое меньше",
  wav: "WAV — без потерь",
  mp3: "MP3",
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
          <h2>Настройки</h2>
          <button className="icon-btn" onClick={close}>
            ×
          </button>
        </header>

        <LookSection />

        <h3>Звук</h3>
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
        <SplitEars routing={config.routing} />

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

        <NeuralSection />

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

/** What Sandbox plays to which ear; saved at once. Only where the headphones
 * have two channels of their own. */
function SplitEars({ routing }: { routing: Routing }) {
  const [split, setSplit] = useState<boolean | null>(null);
  useEffect(() => {
    api.sandboxSettings().then((s) => setSplit(s?.split ?? null), console.warn);
  }, []);
  if (split === null) return null;
  if (routing === "splitMono") return <p className="hint">Со сплит-кабелем наушники моно: Sandbox в разные уши не развести.</p>;
  if (routing !== "masterHeadphones") return null;
  const change = (on: boolean) => {
    setSplit(on);
    api.setSandboxSettings({ split: on }).catch((e) => {
      setSplit(!on);
      useStore.getState().notify(String(e));
    });
  };
  return (
    <label className="check split-ears" title="Работает только в Sandbox, каждое ухо — моно. Без Sandbox наушники звучат как обычно">
      <input type="checkbox" checked={split} onChange={(e) => change(e.target.checked)} />
      Sandbox в разные уши: слева — зал, справа — репетиция
    </label>
  );
}

const CAST_FORMATS: Record<CastFormat, string> = {
  ogg: "Ogg Vorbis",
  aac: "AAC — кодер системы",
  mp3: "MP3",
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
        Трек делится по спектру прямо на компьютере: пара секунд на трек, около 40 МБ памяти на минуту звука. Без нейросети: в вокале
        остаётся часть того, что звучит по центру вместе с голосом. Чище — с моделью, ниже.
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
        <small>
          {s.format === "aac" ? "AAC" : "MP3"} пишется на 44,1 или 48 кГц (звук на других частотах пересчитывается).
          {s.format === "aac" && " Если программа закроется аварийно, такой файл может не открыться — для долгих сетов надёжнее FLAC или MP3."}
        </small>
      )}
      {recording && <small>Изменения подействуют со следующей записи.</small>}
    </section>
  );
}

/** Tones of common control records at 33⅓ rpm. */
const TONES: { hz: number; label: string }[] = [
  { hz: 1000, label: "1 кГц — Serato, Rekordbox" },
  { hz: 2000, label: "2 кГц — Traktor" },
  { hz: 1300, label: "1,3 кГц — MixVibes" },
];

/** Timecode vinyl: applied as soon as something changes. What is on the decks
 * is kept in the store: it also changes while this window is closed. */
function TimecodeSection() {
  const [devices, setDevices] = useState<DeviceInfo[]>([]);
  const [view, setView] = useState<(Pick<TimecodeStatus, "info" | "error"> & { device: string | null }) | null>(null);
  const decks = useStore((s) => s.timecodeDecks);
  const [calibrating, setCalibrating] = useState<number | null>(null);
  const { learning, note } = useTimecode();
  const setNote = (note: { text: string; bad: boolean } | null) => useTimecode.setState({ note });
  useEffect(() => {
    api.timecodeDevices().then(setDevices, console.warn);
    const load = () => {
      const during = useTimecode.getState().learning;
      api.timecodeStatus().then((v) => {
        if (!v) return;
        // (Learned while the answer was on its way: it may be from before.)
        if (during && !useTimecode.getState().learning) return load();
        useStore.setState({ timecodeDecks: v.config.decks });
        setView({ device: v.config.device, info: v.info, error: v.error });
      }, console.warn);
    };
    load();
    return () => setNote(null);
  }, []);
  if (!view) return null;
  const device = devices.find((d) => d.name === view.device) ?? devices.find((d) => d.isDefault);
  const pairs = Math.floor((device?.maxChannels ?? 2) / 2);
  const apply = async (next: TimecodeConfig) => {
    useStore.setState({ timecodeDecks: next.decks });
    setView({ ...view, device: next.device, error: null });
    setNote(null);
    // (Only the input after that: a record may have been learned meanwhile.)
    try {
      const info = await api.timecodeApply(next);
      setView({ device: next.device, info, error: null });
    } catch (e) {
      setView({ device: next.device, info: null, error: String(e) });
    }
  };
  // (The modes as they are now: the badge or a controller may have changed them.)
  const decksNow = () => useStore.getState().timecodeDecks.map((d, i) => ({ ...d, mode: liveMode(i) ?? d.mode }));
  const setDeck = (i: number, next: (d: TimecodeDeck) => TimecodeDeck) => apply({ device: view.device, decks: decksNow().map((d, j) => (j === i ? next(d) : d)) });
  const setMode = (i: number, mode: TimecodeMode) => {
    setNote(null);
    api.timecodeMode(i, mode).then(
      () => patchTimecode(i, { mode }),
      (e) => setNote({ text: String(e), bad: true }),
    );
  };
  const calibrate = async (i: number) => {
    setCalibrating(i);
    setNote(null);
    try {
      const d = await api.timecodeCalibrate(i);
      patchTimecode(i, d);
      setNote({ text: `${deckName(i)}: тон ${d.tone.toFixed(1)} Гц при 33⅓${d.reverse ? ", каналы наоборот — учтено" : ""}`, bad: false });
    } catch (e) {
      setNote({ text: String(e), bad: true });
    } finally {
      setCalibrating(null);
    }
  };
  /** The record's kind, or its tone. */
  const setRecord = async (i: number, value: string) => {
    const { next, known } = switchRecord(i, decksNow()[i], value);
    await setDeck(i, () => next);
    if (!known) setNote({ text: `${deckName(i)}: если скорость не та, запустите пластинку на 0 % и нажмите «Калибровать»`, bad: false });
  };
  const working = learning ? { deck: learning.deck, what: "learn" as const } : calibrating !== null ? { deck: calibrating, what: "calibrate" as const } : null;
  return (
    <section className="record-settings timecode-settings">
      <h3>Таймкод (DVS)</h3>
      <label>
        Вход
        <select value={view.device ?? ""} onChange={(e) => apply({ decks: decksNow(), device: e.target.value || null })}>
          <option value="">Системный по умолчанию</option>
          {devices.map((d) => (
            <option key={d.name} value={d.name}>
              {d.name} ({d.maxChannels} кан.)
            </option>
          ))}
        </select>
      </label>
      {decks.map((d, i) => (
        <TimecodeRow
          key={i}
          deck={i}
          d={d}
          pairs={pairs}
          busy={working && (working.deck === i ? working.what : "other")}
          onChange={(p) => setDeck(i, (d) => ({ ...d, ...p }))}
          onRecord={(v) => setRecord(i, v)}
          onMode={(m) => setMode(i, m)}
          onCalibrate={() => calibrate(i)}
          onLearn={() => void learnRecord(i)}
        />
      ))}
      {pairs === 0 && <p className="error">У этого входа один канал, а таймкоду нужна стерео-пара: выберите звуковую карту с входами для вертушек.</p>}
      {view.info && (
        <p className="stream-info">
          Слушаю: {view.info.device} · {(view.info.sampleRate / 1000).toFixed(1)} kHz · {view.info.channels} кан.
        </p>
      )}
      {view.error && <p className="error">{view.error}</p>}
      {learning && (
        <p className="stream-info timecode-learning">
          {deckName(learning.deck)}: {learningText(learning)}
        </p>
      )}
      {note && <p className={note.bad ? "error" : "stream-info"}>{note.text}</p>}
      <small className="hint">
        Пластинка играет деку: скорость и направление берутся с неё, кнопки Play и темп не нужны. Если скорость не та — запустите пластинку на 0 % и нажмите «Калибровать».
      </small>
      <dl className="timecode-modes">
        {TIMECODE_MODES.map((m) => (
          <div key={m.id}>
            <dt>{m.label}</dt>
            <dd>{m.help}</dd>
          </div>
        ))}
      </dl>
      <SignalFile />
    </section>
  );
}

/** The mode a deck is in, while a record plays it. */
const liveMode = (deck: number): TimecodeMode | null => {
  const d = useStore.getState().status?.decks[deck];
  return d?.timecode != null ? (d.timecodeMode ?? null) : null;
};

/** The control signal for a CD or a record of one's own. */
function SignalFile() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const store = async () => {
    setError(null);
    const path = await save({ defaultPath: "DJ Mode — сигнал таймкода.wav", title: "Сохранить сигнал таймкода", filters: [{ name: "WAV", extensions: ["wav"] }] });
    if (!path) return;
    setBusy(true);
    try {
      await api.timecodeSignalSave(path);
      useStore.getState().notify("Сигнал таймкода сохранён");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="timecode-signal">
      <button className="small" onClick={store} disabled={busy}>
        {busy ? "Записываю…" : "Записать сигнал в файл…"}
      </button>
      <small className="hint">
        WAV, 15 минут, 159 МБ. Запишите на CD, проигрывайте с плеера в вход звуковой карты или отдайте на изготовление пластинки. Не сжимайте в MP3 и не включайте эффекты: программа
        читает по нему место.
      </small>
      {error && <p className="error">{error}</p>}
    </div>
  );
}

function TimecodeRow({
  deck,
  d,
  pairs,
  busy,
  onChange,
  onRecord,
  onMode,
  onCalibrate,
  onLearn,
}: {
  deck: number;
  d: TimecodeDeck;
  pairs: number;
  busy: "calibrate" | "learn" | "other" | null;
  onChange(p: Partial<TimecodeDeck>): void;
  onRecord(value: string): void;
  onMode(m: TimecodeMode): void;
  onCalibrate(): void;
  onLearn(): void;
}) {
  const speed = useStore((s) => s.status?.decks[deck]?.timecode ?? null);
  const signal = useStore((s) => (s.status?.decks[deck]?.timecodeLevel ?? 0) > 0.01);
  const level = useStore((s) => s.status?.decks[deck]?.timecodeLevel ?? 0);
  const locked = useStore((s) => s.status?.decks[deck]?.timecodeLocked ?? false);
  const place = useStore((s) => s.status?.decks[deck]?.timecodePos ?? null);
  const now = useStore((s) => (s.status?.decks[deck]?.timecode != null ? s.status.decks[deck].timecodeMode : null));
  const preset = TONES.find((t) => t.hz === d.tone);
  const code = hasCode(d);
  const mode = code ? (now ?? d.mode) : "relative";
  return (
    <div className="timecode-deck">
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
        <select value={d.record !== "tone" ? d.record : preset ? d.tone : "other"} onChange={(e) => e.target.value !== "other" && onRecord(e.target.value)} title="Пластинка">
          <option value="own">Пластинка DJ Mode</option>
          {d.learned && <option value="learned">Выученная, {codeText(d.learned)}</option>}
          {TONES.map((t) => (
            <option key={t.hz} value={t.hz}>
              {t.label}
            </option>
          ))}
          {d.record === "tone" && !preset && <option value="other">Своя: {d.tone.toFixed(1)} Гц</option>}
        </select>
        <select value={d.rpm45 ? "45" : "33"} onChange={(e) => onChange({ rpm45: e.target.value === "45" })} title="Скорость вертушки">
          <option value="33">33</option>
          <option value="45">45</option>
        </select>
        <span className="timecode-live" title={code ? "Уровень сигнала с пластинки, её скорость и место иглы" : "Уровень сигнала с пластинки и её скорость"}>
          <span className="timecode-level">
            <span style={{ width: `${Math.min(100, Math.sqrt(level) * 100)}%` }} className={signal ? "on" : ""} />
          </span>
          <span className="timecode-place">{d.input !== null && speed !== null && liveText({ speed, signal, code, locked, pos: place })}</span>
        </span>
      </div>
      <div className="timecode-row2">
        <label title={code ? modeOf(mode).help : NEEDS_CODE}>
          Режим
          <select value={mode} disabled={!code} onChange={(e) => onMode(e.target.value as TimecodeMode)}>
            {TIMECODE_MODES.map((m) => (
              <option key={m.id} value={m.id}>
                {m.label}
              </option>
            ))}
          </select>
        </label>
        <button className="small" disabled={d.input === null || busy !== null} onClick={onCalibrate} title="Пластинка должна играть вперёд на 0 %">
          {busy === "calibrate" ? "Слушаю…" : "Калибровать"}
        </button>
        <button
          className="small"
          disabled={d.input === null || busy !== null}
          onClick={onLearn}
          title="Для чужих пластинок с таймкодом: программа найдёт, как на ней записано место. Поставьте иглу в самое начало и запустите вертушку на 0 %"
        >
          {busy === "learn" ? "Учу…" : "Выучить пластинку"}
        </button>
      </div>
    </div>
  );
}
