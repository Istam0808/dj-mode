import { useEffect, useRef, useState } from "react";
import { ask, open as openFile } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { formatDuration } from "../lib/format";
import { useEscape } from "../lib/hooks";
import { addEpisode, draftEpisode, keepText, leaveText, showPodcast, usePodcast } from "../lib/podcast";
import { coverJpeg } from "../lib/podcastCover";
import { episodeLine, episodeNumber, languages, missingText, sameShow, tooLong, trackLine } from "../lib/podcastInfo";
import { AUDIO_EXTENSIONS } from "../lib/sampler";
import { useStore } from "../lib/store";
import type { PodcastDraft, PodcastEpisode, PodcastEpisodeText, PodcastShow, PodcastTrack, PodcastView } from "../lib/types";

const notify = (msg: string) => useStore.getState().notify(msg);
const fail = (e: unknown) => notify(String(e));

export function PodcastWindow() {
  const open = usePodcast((s) => s.open);
  const view = usePodcast((s) => s.view);
  if (!open || !view) return null;
  return <PodcastModal view={view} />;
}

/** While `changed`, leaving asks first. */
function useKeepText(changed: boolean) {
  useEffect(() => (changed ? keepText() : undefined), [changed]);
}

function PodcastModal({ view }: { view: PodcastView }) {
  const draft = usePodcast((s) => s.draft);
  // A podcast without a name begins with the form about it.
  const [about, setAbout] = useState(!view.show.title && !view.episodes.length);
  const [editing, setEditing] = useState<string | null>(null);
  const episode = view.episodes.find((e) => e.guid === editing);
  /** What is written about the podcast and not saved; null: nothing new. Here
   * and not in the form, which goes when the folder is another one. */
  const [typed, setTyped] = useState<PodcastShow | null>(null);
  const latestTyped = useRef(typed);
  latestTyped.current = typed;
  useKeepText(typed != null);
  // Taken up from the message about a recording: what was open has been left.
  useEffect(() => {
    if (!draft) return;
    setEditing(null);
    setTyped(null);
  }, [draft]);
  const write = (p: Partial<PodcastShow>) =>
    setTyped((t) => {
      const next = { ...(t ?? view.show), ...p };
      return sameShow(next, view.show) ? null : next;
    });
  const leaveAbout = () => {
    setTyped(null);
    setAbout(false);
  };
  const close = () => usePodcast.setState({ open: false });
  const back = () => {
    if (draft) usePodcast.setState({ draft: null });
    else if (episode) setEditing(null);
    else if (about && view.show.title) leaveAbout();
    else close();
  };
  const box = useRef<HTMLDivElement>(null);
  useEscape(true, box, () => void leaveText(back));
  const writing = !!draft || !!episode || about;

  /** Another folder. What was typed stays, unless the podcast found there is
   * wanted in its place. */
  const goTo = async (folder: string) => {
    try {
      const v = await api.podcastSet({ folder });
      showPodcast(v, true);
      if (!latestTyped.current || v.folder === view.folder || !(v.show.title || v.episodes.length)) return;
      const text = `В этой папке уже есть подкаст «${v.show.title || "Без названия"}». Показать его вместо набранного текста?`;
      if (await ask(text, { title: "Папка подкаста", kind: "warning" })) setTyped(null);
    } catch (e) {
      fail(e);
    }
  };
  const chooseFolder = async () => {
    const dir = await openFile({ directory: true, multiple: false, title: "Папка подкаста", defaultPath: view.folder });
    if (typeof dir === "string") await goTo(dir);
  };

  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && !writing && close()}>
      <div className="modal wide podcast-window" ref={box}>
        <header>
          <h2>Подкаст</h2>
          <button className="icon-btn" onClick={() => void leaveText(close)} title="Закрыть">
            ×
          </button>
        </header>
        {view.problem ? (
          <Problem view={view} onChoose={chooseFolder} onUsual={() => goTo("")} />
        ) : draft ? (
          <DraftForm key={draft.path} draft={draft} />
        ) : episode ? (
          <EpisodeForm
            title="Изменить выпуск"
            start={episode}
            tracks={episode.tracks}
            action="Сохранить"
            onCancel={() => setEditing(null)}
            onSave={(text) =>
              api.podcastEdit(episode.guid, text).then((v) => {
                showPodcast(v);
                setEditing(null);
              }, fail)
            }
          />
        ) : about ? (
          <ShowForm key={view.folder} view={view} show={typed ?? view.show} onType={write} onFolder={chooseFolder} onClose={leaveAbout} />
        ) : (
          <Episodes view={view} onAbout={() => setAbout(true)} onEdit={setEditing} />
        )}
        {!view.problem && !draft && !episode && <Ready view={view} />}
      </div>
    </div>
  );
}

/** The folder is gone, or what is in it cannot be read. */
function Problem({ view, onChoose, onUsual }: { view: PodcastView; onChoose(): void; onUsual(): void }) {
  return (
    <div className="podcast-problem">
      <p>{view.problem}</p>
      {!view.problem?.includes(view.folder) && <small>{view.folder}</small>}
      <div className="podcast-buttons">
        <button className="small primary" onClick={onChoose}>
          Выбрать папку…
        </button>
        <button className="small" onClick={onUsual} title="Музыка/DJ Mode/Подкаст">
          Обычная папка
        </button>
        <button className="small" onClick={() => api.podcastGet().then((v) => showPodcast(v, true), fail)}>
          Проверить снова
        </button>
      </div>
    </div>
  );
}

async function pickRecording() {
  const rec = await api.recordSettings().catch(() => null);
  const path = await openFile({
    multiple: false,
    directory: false,
    title: "Запись для выпуска",
    defaultPath: rec ? rec.settings.folder || rec.defaultFolder : undefined,
    filters: [{ name: "Записи", extensions: AUDIO_EXTENSIONS }],
  });
  if (typeof path === "string") draftEpisode(path);
}

function Episodes({ view, onAbout, onEdit }: { view: PodcastView; onAbout(): void; onEdit(guid: string): void }) {
  const adding = usePodcast((s) => s.adding != null);
  const { show, episodes } = view;
  const remove = async (e: PodcastEpisode) => {
    const text = `Убрать выпуск «${e.title}» и удалить его файл из папки подкаста? Исходная запись останется.`;
    if (await ask(text, { title: "Убрать выпуск", kind: "warning" })) api.podcastRemove(e.guid).then(showPodcast, fail);
  };
  return (
    <>
      <div className="podcast-head">
        <Cover />
        <div className="podcast-what">
          <b>{show.title || "Без названия"}</b>
          {show.author && <span>{show.author}</span>}
          <small title={show.address || view.folder}>{show.address || "Адрес в интернете не указан"}</small>
        </div>
        <button className="small" onClick={onAbout}>
          О подкасте…
        </button>
      </div>
      {adding && <Adding />}
      <div className="podcast-list">
        {episodes.map((e) => (
          <div key={e.guid} className={`podcast-row ${e.bytes ? "" : "gone"}`}>
            <span className="podcast-number">{e.number}</span>
            <div className="podcast-what" onDoubleClick={() => onEdit(e.guid)}>
              <b title={e.title}>{e.title}</b>
              <small>{e.bytes ? episodeLine(e) : "Файла нет в папке — в ленту выпуск не входит"}</small>
            </div>
            <button className="small" onClick={() => onEdit(e.guid)}>
              Изменить
            </button>
            <button className="small" onClick={() => remove(e)}>
              Убрать
            </button>
          </div>
        ))}
        {!episodes.length && !adding && <p className="hint">Выпусков пока нет. Выберите запись микса: номер, дата, длина и треклист заполнятся сами.</p>}
      </div>
      <footer>
        <button className="small primary" onClick={pickRecording} disabled={adding}>
          Добавить выпуск…
        </button>
      </footer>
    </>
  );
}

function Cover() {
  const cover = usePodcast((s) => s.cover);
  return cover ? <img className="podcast-cover" src={cover} alt="Обложка" /> : <span className="podcast-cover">нет обложки</span>;
}

function Adding() {
  const share = usePodcast((s) => s.adding);
  const [stopping, setStopping] = useState(false);
  if (share == null) return null;
  const percent = Math.floor(share * 100);
  return (
    <div className="podcast-adding">
      <span>Готовлю выпуск… {percent} %</span>
      <div className="podcast-bar">
        <span style={{ width: `${percent}%` }} />
      </div>
      <button
        className="small"
        disabled={stopping}
        onClick={() => {
          setStopping(true);
          api.podcastCancel().catch(fail);
        }}
      >
        Остановить
      </button>
    </div>
  );
}

/** About the podcast. The cover and the folder change at once, the rest
 * with «Сохранить». */
function ShowForm({ view, show, onType, onFolder, onClose }: { view: PodcastView; show: PodcastShow; onType(p: Partial<PodcastShow>): void; onFolder(): void; onClose(): void }) {
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const file = useRef<HTMLInputElement>(null);
  const save = () =>
    api.podcastSet({ show }).then((v) => {
      showPodcast(v);
      onClose();
    }, fail);
  const cover = async (picked: File | undefined) => {
    if (!picked) return;
    setBusy(true);
    try {
      const { jpeg, small } = await coverJpeg(picked);
      showPodcast(await api.podcastCover(jpeg), true);
      setNote(small ? "Картинка маленькая — увеличена до 1400 точек, лучше взять крупнее" : "");
    } catch (e) {
      fail(e);
    }
    setBusy(false);
  };
  return (
    <div className="podcast-form">
      <h3>О подкасте</h3>
      <div className="podcast-about">
        <div className="podcast-side">
          <Cover />
          <button className="small" disabled={busy} onClick={() => file.current?.click()}>
            {busy ? "Готовлю…" : view.show.cover ? "Сменить…" : "Обложка…"}
          </button>
          <input
            ref={file}
            type="file"
            accept="image/*"
            hidden
            onChange={(e) => {
              cover(e.target.files?.[0]);
              // The same file may be picked again.
              e.target.value = "";
            }}
          />
          <small>{note || "Любая картинка: возьмётся квадрат из середины"}</small>
        </div>
        <div className="podcast-fields">
          <div className="row2">
            <label>
              Название
              <input className="text-input" autoFocus maxLength={200} value={show.title} onChange={(e) => onType({ title: e.target.value })} />
            </label>
            <label>
              Автор
              <input className="text-input" maxLength={200} value={show.author} onChange={(e) => onType({ author: e.target.value })} />
            </label>
          </div>
          <label>
            Описание
            <textarea className="text-input" rows={3} maxLength={4000} value={show.description} onChange={(e) => onType({ description: e.target.value })} />
          </label>
          <div className="podcast-row2">
            <label>
              Адрес папки в интернете
              <input
                className="text-input"
                value={show.address}
                placeholder="https://example.com/podcast/"
                spellCheck={false}
                onChange={(e) => onType({ address: e.target.value })}
                title="Где эта папка будет лежать на вашем сайте или хостинге"
              />
            </label>
            <label>
              Язык
              <select value={show.language} onChange={(e) => onType({ language: e.target.value })}>
                {languages(view.show.language).map(([code, name]) => (
                  <option key={code} value={code}>
                    {name}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <label className="check">
            <input type="checkbox" checked={show.explicit} onChange={(e) => onType({ explicit: e.target.checked })} />
            Есть ненормативная лексика
          </label>
        </div>
      </div>
      <div className="podcast-folder">
        Папка
        <div className="folder-pick">
          <span title={view.folder}>
            <bdi>{view.folder}</bdi>
          </span>
          <button className="small" onClick={onFolder}>
            Выбрать…
          </button>
        </div>
        <small>Перенесли папку подкаста — выберите её здесь. В пустой папке начнётся новый подкаст.</small>
      </div>
      <footer>
        {view.show.title && (
          <button className="small" onClick={onClose}>
            Отмена
          </button>
        )}
        <button className="small primary" disabled={!show.title.trim()} onClick={save}>
          Сохранить
        </button>
      </footer>
    </div>
  );
}

function DraftForm({ draft }: { draft: PodcastDraft }) {
  const adding = usePodcast((s) => s.adding != null);
  const name = draft.path.split(/[\\/]/).pop();
  return (
    <EpisodeForm
      title="Новый выпуск"
      start={{ number: draft.number, title: draft.title, description: "", tracklist: draft.tracks.length > 0 }}
      tracks={draft.tracks}
      action="В подкаст"
      busy={adding}
      onCancel={() => usePodcast.setState({ draft: null })}
      onSave={(text) => addEpisode({ ...text, path: draft.path })}
    >
      <p className="podcast-source" title={draft.path}>
        <b>{name}</b>
        <span>
          {draft.secs > 0 ? `${formatDuration(draft.secs)} · ` : ""}
          {draft.convert ? "станет MP3, 192 кбит/с" : "войдёт как есть"}
        </span>
      </p>
    </EpisodeForm>
  );
}

function EpisodeForm({
  title,
  start,
  tracks,
  action,
  busy = false,
  onSave,
  onCancel,
  children,
}: {
  title: string;
  start: PodcastEpisodeText;
  tracks: PodcastTrack[];
  action: string;
  busy?: boolean;
  onSave(text: PodcastEpisodeText): void;
  onCancel(): void;
  children?: React.ReactNode;
}) {
  const [number, setNumber] = useState(String(start.number));
  const [name, setName] = useState(start.title);
  const [description, setDescription] = useState(start.description);
  const [tracklist, setTracklist] = useState(start.tracklist);
  useKeepText(!busy && (number !== String(start.number) || name !== start.title || description !== start.description || tracklist !== start.tracklist));
  const n = episodeNumber(number);
  const listed = tracklist ? tracks : [];
  return (
    <div className="podcast-form">
      <h3>{title}</h3>
      {children}
      <div className="podcast-row2 numbered">
        <label>
          Номер
          <input className={`text-input ${n == null ? "bad" : ""}`} inputMode="numeric" value={number} disabled={busy} onChange={(e) => setNumber(e.target.value)} />
        </label>
        <label>
          Название
          <input className="text-input" autoFocus maxLength={200} value={name} disabled={busy} onChange={(e) => setName(e.target.value)} />
        </label>
      </div>
      <label>
        Описание
        <textarea className="text-input" rows={3} maxLength={4000} value={description} disabled={busy} onChange={(e) => setDescription(e.target.value)} />
      </label>
      <label className="check" title={tracks.length ? undefined : "Рядом с записью нет файла .cue с треклистом"}>
        <input type="checkbox" checked={tracklist && tracks.length > 0} disabled={busy || !tracks.length} onChange={(e) => setTracklist(e.target.checked)} />
        {tracks.length ? "Добавить треклист с временем" : "Треклиста нет: рядом с записью не нашёлся файл .cue"}
      </label>
      {listed.length > 0 && (
        <div className="podcast-tracks">
          {listed.map((t, i) => (
            <span key={i}>{trackLine(t)}</span>
          ))}
        </div>
      )}
      {tooLong(description, listed) && <small>Описание длинное: каталоги берут 4000 байт (около 2000 русских букв), конец в ленту не войдёт.</small>}
      {busy && <Adding />}
      <footer>
        <button className="small" onClick={onCancel}>
          {busy ? "К выпускам" : "Отмена"}
        </button>
        <button className="small primary" disabled={busy || n == null || !name.trim()} onClick={() => n != null && onSave({ number: n, title: name.trim(), description, tracklist: tracklist && tracks.length > 0 })}>
          {action}
        </button>
      </footer>
    </div>
  );
}

/** What is left to do with the folder. */
function Ready({ view }: { view: PodcastView }) {
  const { feed } = view;
  const copy = () =>
    feed &&
    navigator.clipboard.writeText(feed).then(
      () => notify("Ссылка скопирована"),
      () => notify("Не удалось скопировать — выделите ссылку вручную"),
    );
  return (
    <div className="podcast-ready">
      {feed ? (
        <p>
          {view.episodes.some((e) => e.bytes) ? "Готово: загрузите папку целиком на свой хостинг." : "Осталось добавить выпуск."} Ссылка для каталогов: <code>{feed}</code>
        </p>
      ) : (
        <p>{missingText(view.missing)}</p>
      )}
      <div className="podcast-buttons">
        {feed && (
          <>
            <button className="small" onClick={() => api.reveal(view.folder).catch(fail)}>
              Показать папку
            </button>
            <button className="small" onClick={copy}>
              Скопировать ссылку
            </button>
          </>
        )}
        <small>Программа ничего не загружает сама. Выпуск с чужой музыкой каталог может снять.</small>
      </div>
    </div>
  );
}
