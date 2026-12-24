import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ask } from "@tauri-apps/plugin-dialog";
import { api } from "../lib/api";
import { guestName, qrCode, requestSearch, songFinder, songLabel } from "../lib/audienceInfo";
import { useEscape } from "../lib/hooks";
import { refreshRequests, setRequests, useRequests } from "../lib/requests";
import { newestUnread, reader } from "../lib/requestsFlow";
import { timeOf } from "../lib/scheduleInfo";
import { useStore } from "../lib/store";
import type { LibraryTrack, RequestCatalog, RequestItem, RequestsView } from "../lib/types";
import { ContextMenu, type MenuItem } from "./ContextMenu";
import { NumberField } from "./NumberField";

const notify = (msg: string) => useStore.getState().notify(msg);
const fail = (e: unknown) => notify(String(e));

const MAX_TITLE = 60;
const MAX_REPLY = 140;
const QUICK = ["Скоро поставлю", "Сегодня не получится", "Спасибо!"];
/** The list lies before the DJ this long: it has been read, ms. */
const READ = 2000;
/** While a code is on the screen, the computer's address is asked for this
 * often, ms: it changes with the network, and nothing tells of it. */
const ADDRESS = 3000;
const OFFLINE = "Компьютер не подключён к сети — страница откроется только на нём самом.";

/** Songs and messages from the guests' phones. */
export function RequestsPanel() {
  const view = useRequests((s) => s.view);
  // By the number of tracks: an analysis touches them several times a second,
  // and titles seldom change meanwhile.
  const count = useStore((s) => s.library.tracks.length);
  const library = useMemo(() => {
    const { tracks } = useStore.getState().library;
    return { byPath: new Map(tracks.map((t) => [t.path, t])), find: songFinder(tracks) };
  }, [count]);
  const [setup, setSetup] = useState<boolean | null>(null);
  const [big, setBig] = useState(false);
  const [replying, setReplying] = useState<number | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);

  useEffect(() => void refreshRequests(), []);

  const [reading] = useState(() =>
    reader(
      () => newestUnread(useRequests.getState().view?.items ?? []),
      () => api.requestsSeen().catch(console.warn),
      READ,
    ),
  );
  useEffect(() => {
    reading.look();
    return reading.stop;
  }, [reading]);
  // (Under the big code nobody reads the list.)
  const look = big ? undefined : reading.look;

  if (!view) return <div className="tracks requests" />;
  const { settings, items } = view;
  // Open to begin with; not shut by the first request while somebody types.
  if (setup == null) setSetup(!settings.enabled || !items.length);

  const clear = async () => {
    if (await ask("Убрать все заявки? Вернуть их будет нельзя.", { title: "Заявки", kind: "warning" })) api.requestsClear().catch(fail);
  };
  const block = async (r: RequestItem) => {
    if (await ask(`Не принимать заявки от этого гостя (${guestName(r)})? Его заявки уйдут из списка, а новые не придут до перезапуска программы.`, { title: "Заявки", kind: "warning" })) {
      api.requestsBlock(r.id).catch(fail);
    }
  };

  return (
    <div className="tracks requests" onPointerMove={look} onWheel={look} onKeyDown={look}>
      <div className="tracks-bar rq-bar">
        <span className="tracks-title">Заявки</span>
        <label className="rq-check">
          <input type="checkbox" checked={settings.enabled} onChange={(e) => setRequests({ enabled: e.target.checked })} />
          Принимать заявки
        </label>
        <button className={`small ${setup ? "on" : ""}`} onClick={() => setSetup(!setup)} aria-expanded={!!setup} title="Ссылка для гостей, название вечера, поиск, порт">
          Настройки
        </button>
        {view.listening && view.link && (
          <button className="small" onClick={() => setBig(true)} title="Показать код крупно: гость наводит на него камеру телефона">
            QR-код
          </button>
        )}
        <span className="tracks-count">{items.length ? `в списке: ${items.length}` : ""}</span>
        <button className="small rq-clear" disabled={!items.length} onClick={clear}>
          Очистить всё
        </button>
      </div>
      <div className="rq-body">
        {view.error && <p className="rq-error">{view.error}</p>}
        {setup && <Setup view={view} onBig={() => setBig(true)} />}
        {items.map((r) => (
          <Row
            key={r.id}
            r={r}
            track={(r.path && library.byPath.get(r.path)) || library.find(r.song)}
            replying={replying === r.id}
            onReply={(on) => setReplying(on ? r.id : null)}
            onMenu={(x, y) => setMenu({ x, y, items: [{ label: "Не принимать от этого гостя", danger: true, onClick: () => block(r) }] })}
          />
        ))}
        {!items.length && <p className="rq-empty">Заявок пока нет</p>}
        <p className="rq-foot">Хранятся 6 часов, не больше 100</p>
      </div>
      {menu && <ContextMenu {...menu} onClose={closeMenu} />}
      {big && view.link && <BigCode link={view.link} offline={view.offline} title={settings.title} onClose={() => setBig(false)} />}
    </div>
  );
}

/** The code as a picture, right for the network the computer is in now. */
function useCode(link: string): string {
  useEffect(() => {
    const again = () => void refreshRequests();
    again();
    const timer = window.setInterval(again, ADDRESS);
    window.addEventListener("focus", again);
    window.addEventListener("online", again);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", again);
      window.removeEventListener("online", again);
    };
  }, []);
  return useMemo(() => qrCode(link), [link]);
}

/** The code over the whole window: in a low one the panel is lower than it. */
function BigCode({ link, offline, title, onClose }: { link: string; offline: boolean; title: string; onClose(): void }) {
  const code = useCode(link);
  const box = useRef<HTMLDivElement>(null);
  useEscape(true, box, onClose);
  return (
    <div className="modal-backdrop" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="modal rq-big" ref={box}>
        <header>
          <h2>{title || "Заявки гостей"}</h2>
          <button className="icon-btn" onClick={onClose} title="Закрыть (Esc)">
            ×
          </button>
        </header>
        {offline && <p className="rq-error">{OFFLINE}</p>}
        <div className="remote-qr" dangerouslySetInnerHTML={{ __html: code }} />
        <code className="remote-link">{link}</code>
      </div>
    </div>
  );
}

const catalogValue = (c: RequestCatalog) => (c.kind === "list" ? `list:${c.id}` : c.kind);
const catalogOf = (v: string): RequestCatalog => (v === "all" ? { kind: "all" } : v.startsWith("list:") ? { kind: "list", id: Number(v.slice(5)) } : { kind: "off" });

/** What the guests see and may do, and the code that takes them there. */
function Setup({ view, onBig }: { view: RequestsView; onBig(): void }) {
  const lists = useStore((s) => s.lists);
  const { settings } = view;
  const { catalog } = settings;
  const [title, setTitle] = useState<string | null>(null);
  const titled = () => {
    if (title != null && title.trim() !== settings.title) void setRequests({ title: title.trim() });
    setTitle(null);
  };
  const playlists = lists.filter((l) => l.kind === "playlist");
  const gone = catalog.kind === "list" && lists.length > 0 && !playlists.some((l) => l.id === catalog.id);
  return (
    <div className="rq-setup">
      <div className="rq-settings">
        <label>
          <span>Название вечера</span>
          <input
            className="text-input"
            maxLength={MAX_TITLE}
            value={title ?? settings.title}
            placeholder="Его видят гости"
            onChange={(e) => setTitle(e.target.value)}
            onBlur={titled}
            onKeyDown={(e) => {
              if (e.key === "Enter") e.currentTarget.blur();
              if (e.key === "Escape") setTitle(null);
            }}
          />
        </label>
        <label>
          <span>Гости могут искать в</span>
          <select value={catalogValue(catalog)} onChange={(e) => setRequests({ catalog: catalogOf(e.target.value) })}>
            <option value="off">Не могут</option>
            <option value="all">Всей библиотеке</option>
            {gone && <option value={catalogValue(catalog)}>Плейлиста больше нет — искать нельзя</option>}
            {playlists.length > 0 && (
              <optgroup label="Плейлист">
                {playlists.map((l) => (
                  <option key={l.id} value={`list:${l.id}`}>
                    {l.name}
                  </option>
                ))}
              </optgroup>
            )}
          </select>
        </label>
        <label>
          <span>Порт</span>
          <NumberField className="wide-num" value={settings.port} min={1024} max={65535} onChange={(port) => setRequests({ port })} />
        </label>
        <p className="rq-note">Гости видят только исполнителя и название — без файлов и папок.</p>
      </div>
      {view.listening && view.link ? <Code link={view.link} offline={view.offline} onBig={onBig} /> : !settings.enabled && <p className="rq-note rq-off">Включите «Принимать заявки» — здесь появится QR-код: гость откроет страницу в браузере телефона, ставить ничего не нужно.</p>}
    </div>
  );
}

function Code({ link, offline, onBig }: { link: string; offline: boolean; onBig(): void }) {
  const code = useCode(link);
  const copy = () =>
    navigator.clipboard.writeText(link).then(
      () => notify("Ссылка скопирована"),
      () => notify("Не удалось скопировать — выделите ссылку вручную"),
    );
  return (
    <div className="rq-code">
      <button className="remote-qr" onClick={onBig} title="Крупнее" aria-label="QR-код крупнее" dangerouslySetInnerHTML={{ __html: code }} />
      <div className="rq-how">
        <div className="remote-link-row">
          <code className="remote-link">{link}</code>
          <button className="small" onClick={copy}>
            Копировать
          </button>
        </div>
        {offline && <p className="rq-error">{OFFLINE}</p>}
        <p className="rq-note">
          Работает без интернета и сторонних серверов: телефон гостя должен быть в той же сети Wi-Fi, что и этот компьютер. В гостевых сетях кафе и клубов устройства часто не видят друг
          друга — проверьте заранее со своего телефона. Страница открыта всем в этой сети; к пульту и файлам доступа через неё нет. Если система спросит про входящие подключения — разрешите.
        </p>
      </div>
    </div>
  );
}

function Row({ r, track, replying, onReply, onMenu }: { r: RequestItem; track: LibraryTrack | null; replying: boolean; onReply(on: boolean): void; onMenu(x: number, y: number): void }) {
  const find = () => {
    useStore.getState().openSource({ kind: "all" });
    // The whole library, so without the quick filters: they might hide it.
    useStore.setState({ search: requestSearch(r.song, track), quick: { bpm: false, key: false, fresh: false } });
  };
  const toAutomix = () => {
    if (!track) return;
    api.requestsAutomix(r.id, track.path).then((n) => notify(n ? `В Automix: ${songLabel(track)}` : `Уже в Automix: ${songLabel(track)}`), fail);
  };
  const answer = (text: string) => api.requestsReply(r.id, text).then(() => onReply(false), fail);
  return (
    <div className={`rq-row ${r.unread ? "unread" : ""}`}>
      <span className="rq-time">{timeOf(r.at)}</span>
      <div className="rq-what">
        <div className="rq-line">
          {r.song && <b>{r.song}</b>}
          <span className="rq-name">{guestName(r)}</span>
          {r.state === "queued" && <span className="rq-chip queued">В Automix</span>}
          {r.reply && (
            <span className="rq-chip" title={r.reply}>
              Есть ответ
            </span>
          )}
        </div>
        {r.message && <p>{r.message}</p>}
      </div>
      <div className="rq-buttons">
        <button className="small" disabled={!r.song} onClick={find} title="Искать эту песню во всей библиотеке">
          Найти
        </button>
        <button className="small" disabled={!track} onClick={toAutomix} title={track ? `В очередь Automix: ${songLabel(track)}` : "В библиотеке такой песни не нашлось"}>
          В Automix
        </button>
        <button className={`small ${replying ? "on" : ""}`} onClick={() => onReply(!replying)} title="Гость увидит ответ на своей странице" aria-expanded={replying}>
          Ответить
        </button>
        {r.message && (
          <button className="small" onClick={() => api.requestsScreen(r.id).then(() => notify("Сообщение на экране — на 20 секунд"), fail)} title="Показать сообщение в окне видео на 20 секунд">
            На экран
          </button>
        )}
        <button className="small" onClick={() => api.requestsRemove(r.id).catch(fail)} title="Убрать из списка: гость увидит «Просмотрено»">
          Убрать
        </button>
        <button
          className="small"
          onClick={(e) => {
            const b = e.currentTarget.getBoundingClientRect();
            onMenu(b.left, b.bottom + 4);
          }}
          title="Ещё"
          aria-label="Ещё"
        >
          ⋯
        </button>
      </div>
      {replying && <Reply was={r.reply} onSend={answer} onCancel={() => onReply(false)} />}
    </div>
  );
}

/** An answer in one's own words, or a usual one at once. */
function Reply({ was, onSend, onCancel }: { was: string; onSend(text: string): void; onCancel(): void }) {
  const [text, setText] = useState(was);
  const send = () => text.trim() && onSend(text.trim());
  return (
    <div className="rq-reply">
      <input
        className="text-input"
        autoFocus
        maxLength={MAX_REPLY}
        value={text}
        placeholder="Ответ гостю"
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") send();
          if (e.key === "Escape") onCancel();
        }}
      />
      <button className="small primary" disabled={!text.trim()} onClick={send}>
        Отправить
      </button>
      {QUICK.map((q) => (
        <button key={q} className="chip" onClick={() => onSend(q)} title="Отправить сразу">
          {q}
        </button>
      ))}
    </div>
  );
}
