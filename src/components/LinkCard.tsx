// A track by link: the card that asks which deck, the buttons it shares
// with the search box, and ⌘V / Ctrl+V anywhere outside a field.
import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import { downloadLink, useDownloads, type Target } from "../lib/downloads";
import { deckChoices, hasFreeDeck, parseLink, shortUrl, type DeckChoice } from "../lib/links";
import { DECK_NAMES, useStore } from "../lib/store";
import type { DownloadTools } from "../lib/types";

const RIGHTS = "Скачивайте только то, на что у вас есть права: правила YouTube запрещают скачивание без разрешения владельца.";

/** The download already heading for a deck, if any. */
function incomingTo(jobs: ReturnType<typeof useDownloads.getState>["jobs"], deck: number): string | null {
  return Object.values(jobs).find((j) => j.state === "running" && j.deck === deck)?.label ?? null;
}

/** The decks' buttons, as the window shows them now. */
export function useDeckChoices(): DeckChoice[] {
  const four = useStore((s) => s.fourDecks);
  const status = useStore((s) => s.status);
  const decks = useStore((s) => s.decks);
  const automix = useStore((s) => s.automix?.on ?? false);
  const karaoke = useStore((s) => s.karaoke?.now != null);
  const jobs = useDownloads((s) => s.jobs);
  const seen = decks.map((d, i) => ({
    loaded: !!status?.decks[i]?.loaded || !!d.meta,
    playing: !!status?.decks[i]?.playing,
    title: d.meta?.title ?? null,
    incoming: incomingTo(jobs, i),
  }));
  const busy = automix ? "Automix" : karaoke ? "караоке" : null;
  return deckChoices(seen, four ? 4 : 2, status?.sandbox?.deck ?? null, busy);
}

/** The download tools, asked once per card. */
function useTools(): [DownloadTools | null, () => void] {
  const [tools, setTools] = useState<DownloadTools | null>(null);
  const check = () => {
    api.downloadTools().then(setTools, (e) => useStore.getState().notify(String(e)));
  };
  useEffect(check, []);
  return [tools, check];
}

function startText(url: string, target: Target): string {
  const where = typeof target === "number" ? `дека ${DECK_NAMES[target]}` : target === "free" ? "свободная дека" : "библиотека";
  return `Скачиваю: ${shortUrl(url)} → ${where}`;
}

/** Start a link's download and say so. */
export function startLink(url: string, target: Target) {
  const notify = useStore.getState().notify;
  notify(startText(url, target));
  downloadLink(url, target, notify);
}

/** Where Enter sends a link: the deck asked for, else an empty deck,
 * else the library. */
function defaultTarget(choices: DeckChoice[], wanted: number | null): Target {
  const w = choices.find((c) => c.deck === wanted && !c.disabled);
  if (w) return w.deck;
  return hasFreeDeck(choices) ? "free" : null;
}

/** "On deck A / B…", "on a free deck", "library only" for a link. */
export function LinkActions({ url, wanted = null, onStart, tools }: { url: string | null; wanted?: number | null; onStart?: () => void; tools: DownloadTools | null }) {
  const choices = useDeckChoices();
  const ready = !!url && !!tools?.ytdlp;
  const def = defaultTarget(choices, wanted);
  const go = (t: Target) => {
    if (!url || !ready) return;
    startLink(url, t);
    onStart?.();
  };
  return (
    <div className="link-actions">
      {choices.map((c) => (
        <button
          key={c.deck}
          className={`small ${c.replaces ? "replaces" : ""} ${def === c.deck ? "default" : ""}`}
          disabled={!ready || c.disabled}
          title={c.replaces ? "Трек на деке заменится, когда скачается (если деку к тому времени не запустят)" : undefined}
          onClick={() => go(c.deck)}
        >
          {c.label}
        </button>
      ))}
      <button className={`small ${def === "free" ? "default" : ""}`} disabled={!ready || !hasFreeDeck(choices)} onClick={() => go("free")} title="На первую пустую деку, которая не играет">
        На свободную деку
      </button>
      <button className={`small ${def === null ? "default" : ""}`} disabled={!ready} onClick={() => go(null)} title="Скачать, добавить в библиотеку и сразу проанализировать">
        Только в библиотеку
      </button>
    </div>
  );
}

/** What is wrong with the tools, if anything. */
export function ToolsNote({ tools, check }: { tools: DownloadTools | null; check: () => void }) {
  if (!tools) return null;
  if (!tools.ytdlp) {
    return (
      <div className="link-note bad">
        Чтобы скачивать, нужна бесплатная программа yt-dlp: на Mac <code>brew install yt-dlp</code>, на Windows <code>winget install yt-dlp</code>.{" "}
        <button className="small" onClick={check}>
          Проверить снова
        </button>
      </div>
    );
  }
  if (!tools.ffmpeg) return <div className="link-note">без ffmpeg — только M4A и MP3</div>;
  return null;
}

/** The search box held a link: its buttons in place of "nothing found". */
export function SearchLink({ text, onStart }: { text: string; onStart: () => void }) {
  const parsed = useMemo(() => parseLink(text), [text]);
  const [tools, check] = useTools();
  if (!parsed) return null;
  if ("error" in parsed) return <div className="link-strip bad">{parsed.error}</div>;
  return (
    <div className="link-strip">
      <div className="link-site">
        Ссылка с {parsed.site}: <span className="link-url">{shortUrl(parsed.url)}</span>
      </div>
      <LinkActions url={parsed.url} tools={tools} onStart={onStart} />
      <ToolsNote tools={tools} check={check} />
      <div className="link-rights">{RIGHTS}</div>
    </div>
  );
}

/** The card: a link (pasted or typed) and where it goes. */
export function LinkCard() {
  const card = useStore((s) => s.linkCard);
  if (!card) return null;
  return <LinkCardBody key={`${card.url}|${card.deck}`} url={card.url} wanted={card.deck} />;
}

function LinkCardBody({ url, wanted }: { url: string | null; wanted: number | null }) {
  const [text, setText] = useState(url ?? "");
  const [tools, check] = useTools();
  const choices = useDeckChoices();
  const box = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const parsed = text.trim() ? (parseLink(text) ?? { error: "Это не ссылка — нужна ссылка вида https://…" }) : null;
  const link = parsed && "url" in parsed ? parsed.url : null;
  const close = () => useStore.setState({ linkCard: null });

  useEffect(() => {
    if (url) box.current?.focus();
    else input.current?.focus();
  }, [url]);

  const go = (t: Target) => {
    if (!link || !tools?.ytdlp) return;
    startLink(link, t);
    close();
  };
  const onKey = (e: React.KeyboardEvent) => {
    e.stopPropagation();
    if (e.key === "Escape") return close();
    if (e.key === "Enter") {
      e.preventDefault();
      return go(defaultTarget(choices, wanted));
    }
    const n = Number(e.key);
    const typing = e.target === input.current;
    if (!typing && !e.metaKey && !e.ctrlKey && !e.altKey && n >= 1 && n <= 4) {
      const c = choices.find((x) => x.deck === n - 1);
      if (c && !c.disabled) go(c.deck);
    }
  };

  return (
    <div className="link-card" role="dialog" aria-label="Трек по ссылке" tabIndex={-1} ref={box} onKeyDown={onKey}>
      <div className="link-head">
        <span>Трек по ссылке</span>
        <button className="link-x" onClick={close} title="Закрыть (Esc)">
          ✕
        </button>
      </div>
      <input
        ref={input}
        className="link-input"
        placeholder="Вставьте ссылку: https://…"
        value={text}
        spellCheck={false}
        onChange={(e) => setText(e.target.value)}
      />
      <div className={`link-site ${parsed && "error" in parsed ? "bad" : ""}`}>
        {parsed == null ? "YouTube, SoundCloud, Bandcamp и другие сайты, которые понимает yt-dlp" : "error" in parsed ? parsed.error : `${parsed.site} · ${shortUrl(parsed.url)}`}
      </div>
      <LinkActions url={link} wanted={wanted} tools={tools} onStart={close} />
      <ToolsNote tools={tools} check={check} />
      <div className="link-hint">Enter — выделенная кнопка, 1–4 — дека, Esc — закрыть</div>
      <div className="link-rights">{RIGHTS}</div>
    </div>
  );
}

function editable(el: Element | null): boolean {
  if (!el || !(el instanceof HTMLElement)) return false;
  if (el.classList.contains("paste-catcher")) return false;
  return el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.tagName === "SELECT" || el.isContentEditable;
}

/** ⌘V / Ctrl+V outside a field: a link goes on the empty deck under the
 * pointer, else the card asks where. (A hidden field catches the paste:
 * the web view may not fire it with nothing editable focused.) */
export function useLinkPaste() {
  useEffect(() => {
    let hover: number | null = null;
    let back: Element | null = null;
    const catcher = document.createElement("textarea");
    catcher.className = "paste-catcher";
    catcher.tabIndex = -1;
    catcher.setAttribute("aria-hidden", "true");
    document.body.appendChild(catcher);

    const over = (e: PointerEvent) => {
      const d = (e.target as Element | null)?.closest?.("[data-deck]")?.getAttribute("data-deck");
      hover = d == null ? null : Number(d);
    };
    const keydown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || e.code !== "KeyV") return;
      if (editable(document.activeElement)) return;
      back = document.activeElement;
      catcher.value = "";
      catcher.focus();
      // No paste came (an image on the clipboard): give the keys back.
      window.setTimeout(() => document.activeElement === catcher && restore(), 400);
    };
    const restore = () => {
      catcher.value = "";
      if (document.activeElement === catcher) {
        if (back instanceof HTMLElement && back !== document.body) back.focus();
        else catcher.blur();
      }
      back = null;
    };
    const paste = (e: ClipboardEvent) => {
      const fromCatcher = e.target === catcher;
      if (!fromCatcher && editable(e.target as Element | null)) return;
      const st = useStore.getState();
      if (st.settingsOpen || st.helpOpen || st.editing || st.linkCard) {
        if (fromCatcher) setTimeout(restore);
        return;
      }
      const parsed = parseLink(e.clipboardData?.getData("text/plain") ?? "");
      if (fromCatcher) setTimeout(restore);
      if (!parsed) return;
      e.preventDefault();
      if ("error" in parsed) return st.notify(parsed.error);
      const four = st.fourDecks;
      const d = hover != null && hover < (four ? 4 : 2) ? hover : null;
      const snap = st.status;
      const empty = d != null && !snap?.decks[d]?.loaded && !st.decks[d].meta && snap?.sandbox?.deck !== d && !incomingTo(useDownloads.getState().jobs, d);
      const busyAB = (st.automix?.on || st.karaoke?.now != null) && d != null && d < 2;
      if (d != null && empty && !busyAB) {
        startLink(parsed.url, d);
        return;
      }
      useStore.setState({ linkCard: { url: parsed.url, deck: d } });
    };
    document.addEventListener("pointerover", over, { passive: true });
    window.addEventListener("keydown", keydown, true);
    document.addEventListener("paste", paste);
    return () => {
      document.removeEventListener("pointerover", over);
      window.removeEventListener("keydown", keydown, true);
      document.removeEventListener("paste", paste);
      catcher.remove();
    };
  }, []);
}
