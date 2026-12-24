import { useEffect, useState } from "react";
import { ask, open as openFile } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { AUDIO_EXTENSIONS } from "../lib/sampler";
import { useSchedule } from "../lib/schedule";
import { MAX_TEXT } from "../lib/audienceInfo";
import { UNITS, actLabel, actReady, blank, clock, countdown, describe, emptyAct, endsItself, eventName, fileName, join, lay, parseClock, split, ticks, timeOf, type Unit } from "../lib/scheduleInfo";
import { useStore } from "../lib/store";
import type { ScheduleAct, ScheduleEvent, ScheduleView } from "../lib/types";
import { useVideo } from "../video/feed";
import { ScriptField } from "./ScriptField";

/** How far ahead the timeline looks (the app sends as much). */
const SPAN = 12 * 3600;

const fail = (e: unknown) => useStore.getState().notify(String(e));

/** Top bar: opens the schedule; lit while it runs. */
export function ScheduleButton() {
  const view = useSchedule((s) => s.view);
  const running = view?.since != null;
  const next = running ? view.upcoming[0] : undefined;
  const title = running
    ? `Расписание идёт${next ? `. Дальше в ${timeOf(next.at)}: «${nameOf(view, next.id)}»` : ""}`
    : "Расписание событий: треки, анонсы, текст на экране, слайды и скрипты по времени";
  return (
    <button className={`video-btn sched-btn ${running ? "on" : ""}`} onClick={() => useSchedule.setState({ open: true })} title={title} aria-pressed={running}>
      РАСПИСАНИЕ{running ? " ●" : ""}
    </button>
  );
}

function nameOf(view: ScheduleView, id: number) {
  const e = view.schedule.events.find((x) => x.id === id);
  return e ? eventName(e) : "";
}

export function ScheduleWindow() {
  const open = useSchedule((s) => s.open);
  const view = useSchedule((s) => s.view);
  if (!open || !view) return null;
  return <ScheduleModal view={view} />;
}

function ScheduleModal({ view }: { view: ScheduleView }) {
  const [editing, setEditing] = useState<ScheduleEvent | null>(null);
  const [now, setNow] = useState(() => Date.now() / 1000);
  const close = () => useSchedule.setState({ open: false });
  useEffect(() => {
    const clockTimer = window.setInterval(() => setNow(Date.now() / 1000), 1000);
    // Starts that came and went: the app says what is next.
    const refresh = window.setInterval(() => api.scheduleGet().then((v) => useSchedule.setState({ view: v }), console.warn), 15000);
    return () => {
      window.clearInterval(clockTimer);
      window.clearInterval(refresh);
    };
  }, []);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !editing) close();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [editing]);

  const running = view.since != null;
  const events = view.schedule.events;
  const put = (list: ScheduleEvent[]) =>
    api.scheduleSet({ ...view.schedule, events: list }).then(
      (v) => {
        useSchedule.setState({ view: v });
        return true;
      },
      (e) => {
        fail(e);
        return false;
      },
    );
  const save = async (e: ScheduleEvent) => {
    if (await put(e.id ? events.map((x) => (x.id === e.id ? e : x)) : [...events, e])) setEditing(null);
  };
  const remove = async (e: ScheduleEvent) => {
    if (await ask(`Удалить событие «${eventName(e)}»?`, { title: "Удалить событие", kind: "warning" })) put(events.filter((x) => x.id !== e.id));
  };
  const toggle = (e: ScheduleEvent) => put(events.map((x) => (x.id === e.id ? { ...x, on: !x.on } : x)));
  const fire = (e: ScheduleEvent, on: boolean) => api.scheduleFire(e.id, on).catch(fail);
  const run = (on: boolean) => api.scheduleRun(on).catch(fail);

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && !editing && close()}>
      <div className="modal wide schedule">
        <header>
          <h2>
            Расписание событий
            {view.schedule.name && <span className="sched-name">{view.schedule.name}</span>}
          </h2>
          <button className="icon-btn" onClick={close} title="Закрыть (Esc)">
            ×
          </button>
        </header>

        <div className="sched-bar">
          <button className={`sched-run ${running ? "on" : ""}`} onClick={() => run(!running)} disabled={!running && !events.some((e) => e.on)}>
            {running ? "■ Остановить" : "▶ Запустить"}
          </button>
          <span className="sched-state">
            {running ? `Идёт с ${timeOf(view.since!)} · ${countdown(now - view.since!)}` : events.length ? "Не запущено: «через N минут» считается от запуска" : "Пока пусто"}
          </span>
          <Kept view={view} />
        </div>

        <Timeline view={view} now={now} />

        {editing ? (
          <Editor start={editing} running={running} onSave={save} onCancel={() => setEditing(null)} />
        ) : (
          <>
            <div className="sched-list">
              {events.map((e) => {
                const active = view.active.includes(e.id);
                const next = view.upcoming.find((u) => u.id === e.id && u.at > now - 1);
                return (
                  <div key={e.id} className={`sched-row ${e.on ? "" : "off"} ${active ? "active" : ""}`}>
                    <input type="checkbox" checked={e.on} onChange={() => toggle(e)} title={e.on ? "Выключить событие" : "Включить событие"} />
                    <span className={`sched-kind ${e.act.kind}`} title={actLabel(e.act)} />
                    <div className="sched-what" onDoubleClick={() => setEditing(e)}>
                      <b>{eventName(e)}</b>
                      <small>
                        {actLabel(e.act)} · {describe(e)}
                      </small>
                    </div>
                    <span className="sched-when">
                      {active ? (
                        <em>● идёт</em>
                      ) : running && next ? (
                        <>
                          {timeOf(next.at)} <small>через {countdown(next.at - now)}</small>
                        </>
                      ) : running && e.on ? (
                        <small>больше не будет</small>
                      ) : null}
                    </span>
                    <button className="small" onClick={() => fire(e, !active)} title={active ? "Остановить сейчас" : "Запустить сейчас, не дожидаясь времени"}>
                      {active ? "■" : "▶"}
                    </button>
                    <button className="small" onClick={() => setEditing(e)} title="Изменить">
                      ✎
                    </button>
                    <button className="small" onClick={() => remove(e)} title="Удалить">
                      ×
                    </button>
                  </div>
                );
              })}
              {!events.length && <p className="hint">Добавьте событие: трек, анонс, текст на экране, слайды или скрипт — сразу после запуска, через сколько-то минут или в нужное время.</p>}
            </div>
            <footer>
              <button className="small primary" onClick={() => setEditing(blank())}>
                + Событие
              </button>
            </footer>
          </>
        )}
      </div>
    </div>
  );
}

/** Schedules kept by name: open, keep the current one, delete, clear. */
function Kept({ view }: { view: ScheduleView }) {
  const [pick, setPick] = useState("");
  const [naming, setNaming] = useState<string | null>(null);
  const saved = view.saved;
  const chosen = saved.includes(pick) ? pick : "";
  const done = (v: ScheduleView) => useSchedule.setState({ view: v });
  const openSaved = async () => {
    const unsaved = view.schedule.events.length > 0 && !saved.includes(view.schedule.name);
    if (unsaved && !(await ask(`Текущее расписание не сохранено. Открыть «${chosen}» вместо него?`, { title: "Открыть расписание", kind: "warning" }))) return;
    api.scheduleOpen(chosen).then(done, fail);
  };
  const del = async () => {
    if (await ask(`Удалить сохранённое расписание «${chosen}»?`, { title: "Удалить расписание", kind: "warning" })) api.scheduleDelete(chosen).then(done, fail);
  };
  const clear = async () => {
    if (await ask("Убрать все события из текущего расписания? Сохранённые останутся.", { title: "Очистить", kind: "warning" })) api.scheduleClear().then(done, fail);
  };
  const keep = () => {
    if (naming?.trim()) api.scheduleSave(naming).then((v) => (done(v), setNaming(null)), fail);
  };
  if (naming != null) {
    return (
      <div className="sched-kept">
        <input
          className="text-input"
          autoFocus
          value={naming}
          maxLength={80}
          placeholder="Имя расписания"
          onChange={(e) => setNaming(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") keep();
            if (e.key === "Escape") {
              e.stopPropagation();
              setNaming(null);
            }
          }}
        />
        <button className="small primary" onClick={keep} disabled={!naming.trim()}>
          Сохранить
        </button>
        <button className="small" onClick={() => setNaming(null)}>
          Отмена
        </button>
      </div>
    );
  }
  return (
    <div className="sched-kept">
      {saved.length > 0 && (
        <>
          <select value={chosen} onChange={(e) => setPick(e.target.value)} title="Сохранённые расписания">
            <option value="">Сохранённые…</option>
            {saved.map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </select>
          <button className="small" disabled={!chosen} onClick={openSaved}>
            Открыть
          </button>
          <button className="small" disabled={!chosen} onClick={del}>
            Удалить
          </button>
        </>
      )}
      <button className="small" disabled={!view.schedule.events.length} onClick={() => setNaming(view.schedule.name)}>
        Сохранить как…
      </button>
      <button className="small" disabled={!view.schedule.events.length} onClick={clear}>
        Очистить
      </button>
    </div>
  );
}

/** The next twelve hours: when each event starts, and for how long. */
function Timeline({ view, now }: { view: ScheduleView; now: number }) {
  const marks = lay(view.upcoming, now, SPAN);
  const hours = ticks(now, SPAN, 2);
  const lanes = view.schedule.events.filter((e) => marks.has(e.id));
  return (
    <div className="sched-timeline">
      <div className="sched-lane head">
        <span className="sched-lane-name now">{view.since != null ? "сейчас ▸" : "если запустить сейчас ▸"}</span>
        <div className="sched-ticks">
          {hours
            .filter((t) => t.left > 3 && t.left < 97)
            .map((t) => (
              <span key={t.label} className="sched-tick" style={{ left: `${t.left}%` }}>
                {t.label}
              </span>
            ))}
        </div>
      </div>
      {lanes.map((e) => (
        <div key={e.id} className="sched-lane">
          <span className="sched-lane-name">{eventName(e)}</span>
          <div className="sched-lane-bar">
            {hours.map((t) => (
              <i key={t.label} className="sched-grid" style={{ left: `${t.left}%` }} />
            ))}
            {marks.get(e.id)!.map((m) => (
              <span
                key={m.at}
                className={`sched-mark ${e.act.kind}`}
                style={{ left: `${m.left}%`, width: m.width ? `${m.width}%` : undefined }}
                title={`${timeOf(m.at)}${m.until != null ? `–${timeOf(m.until)}` : ""} · ${eventName(e)}`}
              />
            ))}
          </div>
        </div>
      ))}
      {!lanes.length && <div className="sched-empty">В ближайшие 12 часов ничего не запланировано</div>}
    </div>
  );
}

const KINDS: [ScheduleAct["kind"], string][] = [
  ["track", "Трек"],
  ["announce", "Анонс"],
  ["text", "Текст на экране"],
  ["slides", "Слайды"],
  ["script", "Скрипт"],
];

function Editor({ start, running, onSave, onCancel }: { start: ScheduleEvent; running: boolean; onSave(e: ScheduleEvent): void; onCancel(): void }) {
  const [e, setE] = useState(start);
  const [scriptOk, setScriptOk] = useState(true);
  const [endOk, setEndOk] = useState(true);
  const selected = useStore((s) => s.selected);
  const set = (p: Partial<ScheduleEvent>) => setE((x) => ({ ...x, ...p }));
  const act = e.act;
  const setKind = (kind: ScheduleAct["kind"]) => {
    if (kind === act.kind) return;
    const next = emptyAct(kind);
    set({ act: next, ...(endsItself(next) ? { stop: { kind: "never" } } : {}) });
  };
  const pickFile = async () => {
    const path = await openFile({ multiple: false, directory: false, filters: [{ name: "Аудио и видео", extensions: [...AUDIO_EXTENSIONS, "m4v", "mov", "zip"] }] });
    if (typeof path === "string") set({ act: { kind: "track", path } });
  };
  const pickVoice = async () => {
    const path = await openFile({ multiple: false, directory: false, filters: [{ name: "Звук", extensions: AUDIO_EXTENSIONS }] });
    if (typeof path === "string") set({ act: { kind: "announce", text: fileName(path), file: path } });
  };
  const slidesFrom = useVideo((s) => s.settings.slides.folder);
  const ok = actReady(act) && (act.kind !== "script" || (scriptOk && (endOk || !act.end.trim())));
  useEffect(() => {
    const key = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") onCancel();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [onCancel]);

  return (
    <div className="sched-editor">
      <h3>{start.id ? "Изменить событие" : "Новое событие"}</h3>
      <div className="sched-field">
        <span>Что</span>
        <div className="sched-seg">
          {KINDS.map(([k, label]) => (
            <button key={k} className={`small ${act.kind === k ? "on" : ""}`} onClick={() => setKind(k)}>
              {label}
            </button>
          ))}
        </div>
      </div>
      {act.kind === "track" && (
        <div className="sched-field">
          <span />
          <div>
            <div className="folder-pick">
              <span title={act.path}>{act.path || "не выбран"}</span>
              <button className="small" onClick={pickFile}>
                Файл…
              </button>
              <button className="small" disabled={!selected} onClick={() => selected && set({ act: { kind: "track", path: selected } })} title="Трек, выбранный в браузере">
                Выбранный в браузере
              </button>
            </div>
            <small>Встанет на свободную деку A или B и сменит играющую за 3 с. Automix уступит и продолжит после трека.</small>
          </div>
        </div>
      )}
      {act.kind === "text" && (
        <div className="sched-field">
          <span />
          <div>
            <textarea
              className="text-input sched-text"
              rows={3}
              maxLength={500}
              autoFocus
              value={act.text}
              placeholder="С днём рождения, Аня!"
              onChange={(ev) => set({ act: { kind: "text", text: ev.target.value } })}
            />
            <small>Покажется по центру окна видео (и его превью), поверх картинки и текста песни.</small>
          </div>
        </div>
      )}
      {act.kind === "announce" && (
        <div className="sched-field">
          <span />
          <div>
            {act.file ? (
              <div className="folder-pick">
                <span title={act.file}>{act.file}</span>
                <button className="small" onClick={pickVoice}>
                  Другой файл…
                </button>
                <button className="small" onClick={() => set({ act: { kind: "announce", text: "", file: null } })}>
                  Набрать текст
                </button>
              </div>
            ) : (
              <div className="sched-say">
                <textarea
                  className="text-input sched-text"
                  rows={3}
                  maxLength={MAX_TEXT}
                  autoFocus
                  value={act.text}
                  placeholder="Через пять минут — розыгрыш призов"
                  onChange={(ev) => set({ act: { kind: "announce", text: ev.target.value, file: null } })}
                />
                <button className="small" onClick={pickVoice} title="Фраза, записанная своим голосом: до минуты">
                  Свой файл…
                </button>
              </div>
            )}
            <small>Прозвучит в зале. Голос, громкость и что делать с музыкой — как в окне «АНОНС».</small>
          </div>
        </div>
      )}
      {act.kind === "slides" && (
        <div className="sched-field">
          <span />
          <div>
            <div className="folder-pick">
              <span title={slidesFrom ?? undefined}>{slidesFrom ?? "папка не выбрана"}</span>
            </div>
            <small>
              {slidesFrom ? "Картинки из этой папки — на экране видео, поверх клипов; текст караоке остаётся сверху." : "Папка со слайдами выбирается в окне «ВИДЕО»."} Окно видео должно быть открыто.
            </small>
          </div>
        </div>
      )}
      {act.kind === "script" && (
        <>
          <div className="sched-field">
            <span>При старте</span>
            <ScriptField value={act.script} onChange={(script) => set({ act: { ...act, script } })} onValid={setScriptOk} placeholder="video_fx strobe on" autoFocus />
          </div>
          <div className="sched-field">
            <span>При остановке</span>
            <ScriptField value={act.end} onChange={(end) => set({ act: { ...act, end } })} onValid={setEndOk} placeholder="video_fx strobe off (не обязательно)" />
          </div>
          <div className="sched-field">
            <span />
            <small>Те же действия, что на клавишах и MIDI: play, crossfader 0, automix, video on, broadcast… Список — в окне MIDI.</small>
          </div>
        </>
      )}

      <div className="sched-field">
        <span>Когда</span>
        <div className="sched-inline">
          <div className="sched-seg">
            <button className={`small ${e.when.kind === "after" ? "on" : ""}`} onClick={() => e.when.kind !== "after" && set({ when: { kind: "after", secs: 0 } })}>
              Через
            </button>
            <button className={`small ${e.when.kind === "at" ? "on" : ""}`} onClick={() => e.when.kind !== "at" && set({ when: { kind: "at", minute: nextHalfHour() } })}>
              В
            </button>
          </div>
          {e.when.kind === "after" ? (
            <>
              <Length secs={e.when.secs} onChange={(secs) => set({ when: { kind: "after", secs } })} />
              <small>
                {e.when.secs === 0 ? "сразу " : ""}
                {running ? "после сохранения (расписание уже идёт)" : "после запуска расписания"}
              </small>
            </>
          ) : (
            <TimeOfDay minute={e.when.minute} onChange={(minute) => set({ when: { kind: "at", minute } })} />
          )}
        </div>
      </div>

      {!endsItself(act) && (
        <div className="sched-field">
          <span>Остановить</span>
          <div className="sched-inline">
            <div className="sched-seg">
              <button className={`small ${e.stop.kind === "never" ? "on" : ""}`} onClick={() => set({ stop: { kind: "never" } })}>
                {act.kind === "track" ? "Когда трек кончится" : act.kind === "script" ? "Нет" : "Не убирать"}
              </button>
              <button className={`small ${e.stop.kind === "for" ? "on" : ""}`} onClick={() => e.stop.kind !== "for" && set({ stop: { kind: "for", secs: 60 } })}>
                Через
              </button>
              <button className={`small ${e.stop.kind === "until" ? "on" : ""}`} onClick={() => e.stop.kind !== "until" && set({ stop: { kind: "until", minute: nextHalfHour() } })}>
                В
              </button>
            </div>
            {e.stop.kind === "for" && <Length secs={e.stop.secs} onChange={(secs) => set({ stop: { kind: "for", secs: Math.max(1, secs) } })} />}
            {e.stop.kind === "until" && <TimeOfDay minute={e.stop.minute} onChange={(minute) => set({ stop: { kind: "until", minute } })} />}
          </div>
        </div>
      )}

      <div className="sched-field">
        <span>Повтор</span>
        <div className="sched-inline">
          <label className="check">
            <input type="checkbox" checked={e.repeat.every > 0} onChange={(ev) => set({ repeat: ev.target.checked ? { every: 1800, times: 0 } : { every: 0, times: 0 } })} />
            {e.repeat.every > 0 ? "каждые" : "повторять"}
          </label>
          {e.repeat.every > 0 && (
            <>
              <Length secs={e.repeat.every} onChange={(every) => set({ repeat: { ...e.repeat, every: Math.max(1, every) } })} />
              <span className="sched-sep">всего</span>
              <input
                type="number"
                className="text-input num"
                min={0}
                value={e.repeat.times || ""}
                placeholder="∞"
                onChange={(ev) => set({ repeat: { ...e.repeat, times: Math.max(0, Math.floor(Number(ev.target.value) || 0)) } })}
              />
              <small>раз (пусто — пока идёт расписание)</small>
            </>
          )}
        </div>
      </div>

      <div className="sched-field">
        <span>Имя</span>
        <input className="text-input" maxLength={80} value={e.name} placeholder={eventName({ ...e, name: "" })} onChange={(ev) => set({ name: ev.target.value })} />
      </div>

      <footer>
        <small className="hint">{describe(e)}</small>
        <button className="small" onClick={onCancel}>
          Отмена
        </button>
        <button className="small primary" disabled={!ok} onClick={() => onSave({ ...e, name: e.name.trim() })}>
          Сохранить
        </button>
      </footer>
    </div>
  );
}

/** The next full or half hour, here. */
function nextHalfHour() {
  const d = new Date();
  const m = d.getHours() * 60 + d.getMinutes();
  return (Math.floor(m / 30) * 30 + 30) % 1440;
}

/** A number of seconds, minutes or hours. */
function Length({ secs, onChange }: { secs: number; onChange(secs: number): void }) {
  const [unit, setUnit] = useState<Unit>(() => split(secs).unit);
  const per = UNITS.find((u) => u.unit === unit)!.secs;
  const n = secs / per;
  return (
    <span className="sched-len">
      <input
        type="number"
        className="text-input num"
        min={0}
        step="any"
        value={Number.isInteger(n) ? n : Number(n.toFixed(2))}
        onChange={(ev) => onChange(join(Number(ev.target.value), unit))}
      />
      <select
        value={unit}
        onChange={(ev) => {
          const u = ev.target.value as Unit;
          setUnit(u);
          onChange(join(n, u));
        }}
      >
        {UNITS.map((u) => (
          <option key={u.unit} value={u.unit}>
            {u.label}
          </option>
        ))}
      </select>
    </span>
  );
}

/** A time of day, as hours and minutes. */
function TimeOfDay({ minute, onChange }: { minute: number; onChange(minute: number): void }) {
  return (
    <input
      type="time"
      className="text-input sched-time"
      value={clock(minute)}
      onChange={(ev) => {
        const m = parseClock(ev.target.value);
        if (m != null) onChange(m);
      }}
    />
  );
}

