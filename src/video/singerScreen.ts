// The singer's screen, drawn: the lyrics of the song being sung, big, word
// by word, with the lines to come and a count through the pauses; CD+G
// graphics as they are; between songs, who sings next.
import { api } from "../lib/api";
import type { DeckMedia, KaraokeState } from "../lib/types";
import { CDG_H, CDG_W, CdgPlayer } from "./cdg";
import { deckFeed, deckPosition } from "./feed";
import { parseLrc, type LrcLine } from "./lrc";
import { takeNews } from "./media";
import { COUNT, clock, lyricView, singerDeck } from "./singer";

/** Lines shown under the one being sung. */
const BELOW = 2;
/** Singers named after the next one, between songs. */
const THEN = 4;

interface Song {
  deck: number;
  media: DeckMedia;
  lines: LrcLine[];
  cdg: CdgPlayer | null;
  image: ImageData | null;
  /** The CD+G could not be read. */
  failed: boolean;
  gone: boolean;
}

type Mode = "idle" | "lyrics" | "cdg" | "none" | "wait";

export class SingerScreen {
  private media: (DeckMedia | null)[] = [];
  private karaoke: KaraokeState | null = null;
  private song: Song | null = null;
  private frame = 0;
  private mode: Mode | null = null;
  private textKey = "";
  private infoKey = "";
  private words: { el: HTMLSpanElement; from: number; len: number; w: number }[] = [];
  private el: Record<string, HTMLElement> = {};
  private cdgCanvas: HTMLCanvasElement;
  private cdgCtx: CanvasRenderingContext2D | null;

  constructor(private root: HTMLElement) {
    const e = this.el;
    e.top = div(root, "sg-top");
    e.who = div(e.top, "sg-who");
    e.song = div(e.top, "sg-song");
    e.left = div(e.top, "sg-left");
    e.main = div(root, "sg-main");
    this.cdgCanvas = document.createElement("canvas");
    this.cdgCanvas.className = "sg-cdg";
    this.cdgCanvas.width = CDG_W;
    this.cdgCanvas.height = CDG_H;
    e.main.appendChild(this.cdgCanvas);
    this.cdgCtx = this.cdgCanvas.getContext("2d");
    e.lyrics = div(e.main, "sg-lyrics");
    e.prev = div(e.lyrics, "sg-prev");
    e.cur = div(e.lyrics, "sg-cur");
    e.pause = div(e.lyrics, "sg-pause");
    e.pauseLabel = div(e.pause, "sg-pause-label");
    e.count = div(e.pause, "sg-count");
    e.bar = div(div(e.pause, "sg-bar"), "sg-bar-fill");
    e.next = div(e.lyrics, "sg-next");
    e.none = div(e.main, "sg-none");
    e.none.textContent = "Текста для этой песни нет";
    e.idle = div(root, "sg-idle");
    e.idleHead = div(e.idle, "sg-idle-head");
    e.idleName = div(e.idle, "sg-idle-name");
    e.idleSong = div(e.idle, "sg-idle-song");
    e.idleMore = div(e.idle, "sg-idle-more");
    e.progress = div(div(root, "sg-progress"), "sg-progress-fill");
    e.bottom = div(root, "sg-bottom");
    this.frame = requestAnimationFrame(this.draw);
  }

  destroy() {
    cancelAnimationFrame(this.frame);
    if (this.song) this.song.gone = true;
    this.root.replaceChildren();
  }

  setMedia(media: (DeckMedia | null)[]) {
    this.media = media;
  }

  setKaraoke(k: KaraokeState | null) {
    this.karaoke = k;
  }

  /** Follow the song on `deck` (none: between songs). */
  private follow(deck: number | null) {
    const m = deck != null ? this.media[deck] : null;
    const was = this.song;
    if (was && m && was.deck === deck) {
      if (was.media === m) return;
      const { lines } = was;
      if (takeNews(was, m)) {
        // Edited or censored words: the lines on the screen are drawn anew.
        if (was.lines !== lines) this.textKey = "";
        return;
      }
    }
    if (was) was.gone = true;
    this.song = null;
    // (The key holds line numbers, which two songs may share.)
    this.textKey = "";
    if (deck == null || !m) return;
    const song: Song = { deck, media: m, lines: m.lyrics ? parseLrc(m.lyrics) : [], cdg: null, image: null, failed: false, gone: false };
    this.song = song;
    if (m.cdg) {
      api
        .deckCdg(deck, m.trackId)
        .then((b) => {
          if (song.gone) return;
          song.cdg = new CdgPlayer(new Uint8Array(b));
          song.image = new ImageData(CDG_W, CDG_H);
        })
        .catch((err) => {
          song.failed = true;
          api.videoLog(`экран певца: ${err}`);
        });
    }
  }

  private draw = (now: number) => {
    this.frame = requestAnimationFrame(this.draw);
    const decks = deckFeed.status?.decks ?? [];
    this.follow(singerDeck(decks, this.media, this.karaoke));
    const song = this.song;
    let mode: Mode = "idle";
    if (song) {
      if (song.cdg) mode = "cdg";
      else if (song.lines.length) mode = "lyrics";
      else if (song.media.cdg && !song.failed) mode = "wait";
      else mode = "none";
    }
    if (mode !== this.mode) {
      this.mode = mode;
      this.root.dataset.mode = mode;
      this.textKey = "";
      this.infoKey = "";
    }
    if (!song) return this.drawIdle();
    const d = decks[song.deck];
    const time = deckPosition(song.deck, now);
    this.drawInfo(song, d?.duration ?? 0, time);
    if (mode === "cdg" && song.cdg && song.image && this.cdgCtx) {
      song.cdg.seek(time);
      if (song.cdg.dirty) {
        song.cdg.draw(song.image);
        this.cdgCtx.putImageData(song.image, 0, 0);
      }
    } else if (mode === "lyrics") {
      this.drawLyrics(song.lines, time);
    }
  };

  /** Who sings, the song, the time left, who is next. */
  private drawInfo(song: Song, duration: number, time: number) {
    const e = this.el;
    const m = song.media;
    const next = this.karaoke?.queue[0];
    const left = duration > 0 ? `−${clock(duration - time)}` : "";
    const key = [m.singer, m.title, m.artist, m.path, left, next?.singer, next?.title].join("\u0000");
    if (key !== this.infoKey) {
      this.infoKey = key;
      e.who.textContent = m.singer ? `Поёт: ${m.singer}` : "";
      const title = m.title || m.path.split(/[\\/]/).pop() || "";
      e.song.textContent = m.artist ? `${title} — ${m.artist}` : title;
      e.left.textContent = left;
      e.bottom.textContent = next ? `Следующий: ${next.singer || "без имени"} — ${next.title}` : "";
    }
    e.progress.style.width = `${duration > 0 ? Math.min(100, (time / duration) * 100) : 0}%`;
  }

  private drawLyrics(lines: LrcLine[], time: number) {
    const e = this.el;
    const v = lyricView(lines, time, BELOW + 1);
    const text = (i: number | undefined) => (i != null && i >= 0 ? lines[i].text : "");
    // In a short pause the next line takes the big place, not sung yet.
    const pausing = v.wait != null;
    const big = v.cur >= 0 ? v.cur : pausing ? -1 : (v.next[0] ?? -1);
    const below = v.cur >= 0 || pausing ? v.next : v.next.slice(1);
    const counting = pausing && v.wait! <= COUNT;
    const label = pausing && !counting ? `${v.intro ? "Вступление" : "Проигрыш"} · ${Math.ceil(v.wait!)} с` : "";
    const count = counting ? String(Math.max(1, Math.ceil(v.wait!))) : "";
    const key = [v.prev, big, below.slice(0, BELOW).join(","), label, count].join("\u0000");
    if (key !== this.textKey) {
      this.textKey = key;
      e.prev.textContent = text(v.prev);
      this.setLine(text(big));
      e.cur.classList.toggle("ahead", big >= 0 && big !== v.cur);
      e.pause.classList.toggle("on", pausing);
      e.pauseLabel.textContent = label;
      e.count.textContent = count;
      e.next.replaceChildren();
      for (const i of below.slice(0, BELOW)) div(e.next, "sg-next-line").textContent = text(i);
    }
    if (pausing) e.bar.style.width = `${v.pause > 0 ? Math.min(100, (v.wait! / v.pause) * 100) : 0}%`;
    // Word by word: sung words lit, the one being sung lit in part.
    const sung = big === v.cur && big >= 0 ? v.part * lines[big].text.length : 0;
    for (const w of this.words) {
      const k = Math.max(0, Math.min(1, (sung - w.from) / w.len));
      if (Math.abs(k - w.w) < 0.004 && !(k === 1 && w.w !== 1)) continue;
      w.w = k;
      w.el.style.setProperty("--w", `${(k * 100).toFixed(1)}%`);
    }
  }

  /** The big line, a span per word (so the highlight follows a wrapped line). */
  private setLine(line: string) {
    const cur = this.el.cur;
    cur.replaceChildren();
    this.words = [];
    let at = 0;
    for (const part of line.split(/(\s+)/)) {
      if (!part) continue;
      if (/^\s+$/.test(part)) {
        cur.append(part);
      } else {
        const el = document.createElement("span");
        el.textContent = part;
        cur.append(el);
        this.words.push({ el, from: at, len: part.length, w: -1 });
      }
      at += part.length;
    }
  }

  /** Between songs: who sings next. */
  private drawIdle() {
    const e = this.el;
    const k = this.karaoke;
    let head = "Экран певца";
    let name = "";
    let song = "Текст появится, когда начнётся песня";
    let more = "";
    const songOf = (x: { title: string; artist: string }) => (x.artist ? `${x.title} — ${x.artist}` : x.title);
    if (k?.now) {
      head = "Приготовьтесь";
      name = k.now.entry.singer || "Без имени";
      song = songOf(k.now.entry);
    } else if (k?.queue.length) {
      head = "Следующий певец";
      name = k.queue[0].singer || "Без имени";
      song = songOf(k.queue[0]);
      const then = k.queue.slice(1, 1 + THEN).map((x) => x.singer || "без имени");
      const rest = k.queue.length - 1 - then.length;
      if (then.length) more = `Затем: ${then.join(", ")}${rest > 0 ? ` и ещё ${rest}` : ""}`;
    }
    const key = [head, name, song, more].join("\u0000");
    if (key === this.infoKey) return;
    this.infoKey = key;
    e.idleHead.textContent = head;
    e.idleName.textContent = name;
    e.idleSong.textContent = song;
    e.idleMore.textContent = more;
  }
}

function div(parent: HTMLElement, cls: string): HTMLDivElement {
  const e = document.createElement("div");
  e.className = cls;
  parent.appendChild(e);
  return e;
}
