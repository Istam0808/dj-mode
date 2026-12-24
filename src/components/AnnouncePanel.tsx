import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { ask, open as openFile } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { closeAnnounce, openAnnounce, setAnnounce, tryAnnounce, useAnnounce } from "../lib/announce";
import { MAX_PHRASES, MAX_TEXT, voiceGroups } from "../lib/audienceInfo";
import { formatShift } from "../lib/format";
import { useEscape } from "../lib/hooks";
import { AUDIO_EXTENSIONS } from "../lib/sampler";
import { fileName } from "../lib/scheduleInfo";
import { useStore } from "../lib/store";
import type { AnnounceSettings, AnnounceView, Phrase } from "../lib/types";
import { NumberField } from "./NumberField";

const notify = (msg: string) => useStore.getState().notify(msg);

/** Top bar: opens the announcements; lit while one is heard. A narrow window
 * has room for the icon only. */
export function AnnounceButton() {
  const playing = useStore((s) => !!s.status?.announce?.playing);
  const phones = useStore((s) => !!s.status?.announce?.phones);
  const title = playing ? (phones ? "Анонс: звучит в наушниках" : "Анонс: звучит в зале") : "Анонс: фраза системным голосом или свой файл, в зал или в наушники";
  return (
    <button className={`video-btn announce-btn ${playing ? "on" : ""}`} onClick={openAnnounce} title={title} aria-label="Анонс" aria-pressed={playing}>
      <Horn />
      <span className="announce-word">АНОНС</span>
    </button>
  );
}

function Horn() {
  return (
    <svg className="announce-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
      <path d="M2 6.2v3.6h2.4L10 13V3L4.4 6.2z" fill="currentColor" />
      <path d="M4.8 10.2l1 3.4h1.7l-.9-2.6M12 5.8a3 3 0 0 1 0 4.4M13.4 4a5.4 5.4 0 0 1 0 8" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

export function AnnounceWindow() {
  const open = useAnnounce((s) => s.open);
  const view = useAnnounce((s) => s.view);
  if (!open || !view) return null;
  return <AnnounceModal view={view} />;
}

const OVER: { id: AnnounceSettings["over"]; label: string; hint: string }[] = [
  { id: "duck", label: "Тише", hint: "Музыка становится тише и возвращается сама" },
  { id: "voice", label: "Без вокала", hint: "Голос певца убирается на стемах. Если трек на них не разделён — музыка станет тише" },
  { id: "none", label: "Как есть", hint: "Музыка играет как играла" },
];

const pickSound = async () => {
  const path = await openFile({ multiple: false, directory: false, title: "Фраза, записанная своим голосом", filters: [{ name: "Звук", extensions: AUDIO_EXTENSIONS }] });
  return typeof path === "string" ? path : null;
};

function AnnounceModal({ view }: { view: AnnounceView }) {
  const text = useAnnounce((s) => s.text);
  const problem = useAnnounce((s) => s.problem);
  const [editing, setEditing] = useState<number | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  /** The phrase of the list that was asked for last, from 0. */
  const asked = useRef<number | null>(null);
  // A refusal takes its room from the list: what it is about stays in sight.
  useLayoutEffect(() => {
    if (problem && asked.current != null) list.current?.children[asked.current]?.scrollIntoView({ block: "nearest" });
  }, [problem]);
  useEscape(true, box, () => (editing != null ? setEditing(null) : closeAnnounce()));

  const s = view.settings;
  const phrase: Phrase = { text: text.trim(), file: null };
  const attempt = (n: number | null, act: () => Promise<unknown>) => {
    asked.current = n;
    void tryAnnounce(act);
  };
  const play = (p: Phrase, phones: boolean, n: number | null = null) => attempt(n, () => api.announcePlay(p, phones));
  const toPad = () => attempt(null, async () => notify(`Анонс — на пэде сэмплера: ${await api.announceToPad(phrase)}`));

  const full = s.phrases.length >= MAX_PHRASES;
  const known = s.phrases.findIndex((p) => !p.file && p.text === phrase.text);
  const keep = () => setAnnounce({ phrases: [...s.phrases, phrase] });
  const addFile = async () => {
    const file = await pickSound();
    const now = useAnnounce.getState().view?.settings.phrases;
    if (file && now && now.length < MAX_PHRASES) setAnnounce({ phrases: [...now, { text: fileName(file).slice(0, MAX_TEXT), file }] });
  };

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && editing == null && closeAnnounce()}>
      <div className="modal wide announce" ref={box}>
        <header>
          <h2>Анонс</h2>
          <button className="icon-btn" onClick={closeAnnounce} title="Закрыть (Esc)">
            ×
          </button>
        </header>

        <textarea
          className="text-input an-text"
          rows={3}
          maxLength={MAX_TEXT}
          autoFocus
          value={text}
          placeholder="Встречаем именинницу! Через пять минут — розыгрыш призов"
          onChange={(e) => useAnnounce.setState({ text: e.target.value })}
        />
        <div className="an-actions">
          <button className="small" disabled={!phrase.text || !!view.phones} onClick={() => play(phrase, true)} title={view.phones ?? "Только в наушниках: зал не услышит"}>
            🎧 Слушать
          </button>
          <button className="small primary" disabled={!phrase.text} onClick={() => play(phrase, false)} title="Услышат зал, запись и эфир">
            В зал
          </button>
          <StopButton busy={view.busy} />
          <Saying busy={view.busy} />
          <button className="small" disabled={!phrase.text} onClick={toPad} title="Готовый звук — на свободный пэд банка «АНОНСЫ»">
            На пэд сэмплера
          </button>
          <button
            className="small"
            disabled={!phrase.text || full || known >= 0}
            onClick={keep}
            title={known >= 0 ? `Уже есть: заготовка ${known + 1}` : full ? `Заготовок не больше ${MAX_PHRASES}` : "Оставить фразу под номером"}
          >
            В заготовки
          </button>
        </div>
        {problem && <p className="an-problem">{problem}</p>}

        {/* Scrolls by itself: the buttons, what is said and a refusal stay in
            sight, whichever phrase was asked for. */}
        <div className="an-rest">
          <div className="an-setup">
            <VoiceSettings s={s} />
            <section>
              <h3>Музыка, пока звучит анонс</h3>
              <div className="an-over">
                {OVER.map((o) => (
                  <button key={o.id} className={`small ${s.over === o.id ? "on" : ""}`} onClick={() => setAnnounce({ over: o.id })} title={o.hint} aria-pressed={s.over === o.id}>
                    {o.label}
                  </button>
                ))}
                {s.over !== "none" && (
                  <span className="an-duck">
                    {s.over === "voice" ? "или тише на" : "на"}
                    <NumberField value={s.duckDb} min={3} max={24} onChange={(duckDb) => setAnnounce({ duckDb })} title="Насколько тише станет музыка: 3–24 дБ" />
                    дБ
                  </span>
                )}
              </div>
              {s.over === "voice" && <p className="an-note">{OVER[1].hint}.</p>}
              <p className="an-note">Голоса — от системы, интернет не нужен, текст никуда не отправляется.</p>
              {view.mac && (
                <p className="an-note">
                  Apple разрешает системные голоса macOS только для личного, некоммерческого использования. Для платных и публичных мероприятий запишите фразу своим голосом и добавьте её через
                  «Свой файл…».
                </p>
              )}
            </section>
          </div>

          <section>
            <div className="an-head">
              <h3>Заготовки</h3>
              <span className="an-note">
                {s.phrases.length ? (
                  <>
                    Клавишей, пэдом или с пульта: <code>announce 1</code> — первая, <code>announce 2</code> — вторая
                  </>
                ) : (
                  "Фразы под рукой: из текста выше или из файла"
                )}
              </span>
              <button className="small" disabled={full} onClick={addFile} title={full ? `Заготовок не больше ${MAX_PHRASES}` : "Фраза, записанная своим голосом: до минуты. Музыка на это время станет тише"}>
                Свой файл…
              </button>
            </div>
            <div className="an-phrases" ref={list}>
              {s.phrases.map((p, i) =>
                editing === i ? (
                  <PhraseEditor
                    key={i}
                    number={i + 1}
                    start={p}
                    onCancel={() => setEditing(null)}
                    onSave={(next) => {
                      setAnnounce({ phrases: s.phrases.map((x, k) => (k === i ? next : x)) });
                      setEditing(null);
                    }}
                  />
                ) : (
                  <PhraseRow
                    key={i}
                    number={i + 1}
                    phrase={p}
                    phones={view.phones}
                    onPlay={(phones) => play(p, phones, i)}
                    onEdit={() => setEditing(i)}
                    onRemove={async () => {
                      const moves = i < s.phrases.length - 1 ? " Номера следующих сдвинутся." : "";
                      if (!(await ask(`Удалить заготовку «${short(p.text)}»?${moves}`, { title: "Удалить заготовку", kind: "warning" }))) return;
                      setEditing(null);
                      setAnnounce({ phrases: (useAnnounce.getState().view?.settings.phrases ?? []).filter((_, k) => k !== i) });
                    }}
                  />
                ),
              )}
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}

const short = (s: string) => (s.length > 60 ? `${s.slice(0, 59)}…` : s);

function StopButton({ busy }: { busy: boolean }) {
  const playing = useStore((s) => !!s.status?.announce?.playing);
  return (
    <button className="small" disabled={!playing && !busy} onClick={() => api.announceStop().catch((e) => notify(String(e)))} title="Замолчать сейчас">
      ■ Стоп
    </button>
  );
}

/** What it does now, and how far it is. */
function Saying({ busy }: { busy: boolean }) {
  const playing = useStore((s) => !!s.status?.announce?.playing);
  const phones = useStore((s) => !!s.status?.announce?.phones);
  const done = useStore((s) => Math.round((s.status?.announce?.progress ?? 0) * 100));
  return (
    <span className={`an-saying ${playing && !phones ? "hall" : ""}`} role="status">
      {busy ? "Готовлю голос…" : playing ? (phones ? "Звучит в наушниках" : "Звучит в зале") : ""}
      {playing && !busy && (
        <span className="an-progress">
          <span style={{ width: `${done}%` }} />
        </span>
      )}
    </span>
  );
}

function VoiceSettings({ s }: { s: AnnounceSettings }) {
  const voices = useAnnounce((st) => st.voices);
  const noVoices = useAnnounce((st) => st.noVoices);
  const groups = useMemo(() => voiceGroups(voices ?? []), [voices]);
  const gone = s.voice != null && voices != null && !voices.some((v) => v.id === s.voice);
  return (
    <section>
      <h3>Голос</h3>
      <select value={s.voice ?? ""} onChange={(e) => setAnnounce({ voice: e.target.value || null })} aria-label="Голос">
        <option value="">Авто — по языку текста</option>
        {gone && <option value={s.voice!}>Выбранного голоса больше нет — будет «Авто»</option>}
        {/* (Until the list is here: what is chosen.) */}
        {s.voice != null && voices == null && <option value={s.voice}>{s.voice}</option>}
        {groups.map((g) => (
          <optgroup key={g.lang} label={g.label}>
            {g.voices.map((v) => (
              <option key={v.id} value={v.id}>
                {v.label}
              </option>
            ))}
          </optgroup>
        ))}
      </select>
      {noVoices && <p className="an-note">{noVoices}. Свои файлы работают и так.</p>}
      <div className="an-sliders">
        <Slider label="Скорость" value={Math.round(s.speed * 100)} min={60} max={160} step={5} usual={100} text={(v) => `${v} %`} onChange={(v) => setAnnounce({ speed: v / 100 })} />
        <Slider label="Высота" value={s.pitch} min={-6} max={6} step={1} usual={0} text={(v) => `${formatShift(v)} пт`} title="В полутонах" onChange={(pitch) => setAnnounce({ pitch })} />
        <Slider label="Громкость" value={Math.round(s.volume * 100)} min={0} max={100} step={1} usual={80} text={(v) => `${v} %`} onChange={(v) => setAnnounce({ volume: v / 100 })} />
      </div>
      <label className="check">
        <input type="checkbox" checked={s.echo} onChange={(e) => setAnnounce({ echo: e.target.checked })} />
        Эхо
      </label>
    </section>
  );
}

function Slider({
  label,
  value,
  min,
  max,
  step,
  usual,
  text,
  title,
  onChange,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  usual: number;
  text(v: number): string;
  title?: string;
  onChange(v: number): void;
}) {
  return (
    <>
      <span title={title}>{label}</span>
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        aria-label={label}
        onChange={(e) => onChange(Number(e.target.value))}
        onDoubleClick={() => onChange(usual)}
        title={`${title ? `${title}. ` : ""}Двойной щелчок — как обычно`}
      />
      <output>{text(value)}</output>
    </>
  );
}

function PhraseRow({ number, phrase, phones, onPlay, onEdit, onRemove }: { number: number; phrase: Phrase; phones: string | null; onPlay(phones: boolean): void; onEdit(): void; onRemove(): void }) {
  return (
    <div className="an-phrase">
      <span className="an-number">{number}</span>
      <span className="an-words" title={phrase.file ?? phrase.text} onDoubleClick={onEdit}>
        {phrase.text || fileName(phrase.file ?? "")}
        {phrase.file && <em>файл</em>}
      </span>
      <button className="small" disabled={!!phones} onClick={() => onPlay(true)} title={phones ?? "Слушать в наушниках"} aria-label="Слушать">
        🎧
      </button>
      <button className="small" onClick={() => onPlay(false)}>
        В зал
      </button>
      <button className="small" onClick={onEdit} title="Изменить">
        ✎
      </button>
      <button className="small" onClick={onRemove} title="Удалить">
        ×
      </button>
    </div>
  );
}

function PhraseEditor({ number, start, onSave, onCancel }: { number: number; start: Phrase; onSave(p: Phrase): void; onCancel(): void }) {
  const [p, setP] = useState(start);
  const ready = !!p.file || !!p.text.trim();
  const pick = async () => {
    const file = await pickSound();
    if (file) setP((x) => ({ text: x.text === start.text ? fileName(file).slice(0, MAX_TEXT) : x.text, file }));
  };
  return (
    <div className="an-phrase editing">
      <span className="an-number">{number}</span>
      <textarea
        className="text-input an-text"
        rows={2}
        maxLength={MAX_TEXT}
        autoFocus
        value={p.text}
        placeholder={p.file ? "Название" : "Что сказать"}
        onChange={(e) => setP({ ...p, text: e.target.value })}
      />
      <span className="an-buttons">
        {p.file && (
          <button className="small" onClick={pick} title={p.file}>
            Другой файл…
          </button>
        )}
        <button className="small" onClick={onCancel}>
          Отмена
        </button>
        <button className="small primary" disabled={!ready} onClick={() => onSave({ text: p.text.trim() || fileName(p.file ?? ""), file: p.file })}>
          Сохранить
        </button>
      </span>
    </div>
  );
}
