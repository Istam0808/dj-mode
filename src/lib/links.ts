// Links to one track (YouTube, SoundCloud, Bandcamp… whatever yt-dlp
// takes): read from pasted text for instant hints. The backend checks
// again and has the last word.

export type Parsed = { url: string; site: string; youtube: boolean } | { error: string } | null;

const NOT_A_LINK = "Это не ссылка — нужна ссылка вида https://…";
const PLAYLIST = "Это плейлист — вставьте ссылку на один трек";
const CHANNEL = "Это канал — вставьте ссылку на один трек";
const LAN = "Это адрес в локальной сети — такие ссылки не скачиваются";

const VIDEO_ID = /^[A-Za-z0-9_-]{11}$/;

/** The site's name, as people know it. */
export function siteLabel(host: string): string {
  const h = host.toLowerCase().replace(/^(www|m)\./, "");
  if (h === "music.youtube.com") return "YouTube Music";
  if (h === "youtube.com" || h === "youtu.be" || h === "youtube-nocookie.com") return "YouTube";
  if (h === "soundcloud.com" || h.endsWith(".soundcloud.com")) return "SoundCloud";
  if (h === "bandcamp.com" || h.endsWith(".bandcamp.com")) return "Bandcamp";
  if (h === "vimeo.com") return "Vimeo";
  if (h === "mixcloud.com") return "Mixcloud";
  return h;
}

function localHost(h: string): boolean {
  if (h.startsWith("[")) {
    const v6 = h.slice(1, -1).toLowerCase();
    return v6 === "::1" || v6 === "::" || /^f[cd]/.test(v6) || /^fe[89ab]/.test(v6);
  }
  const v4 = h.split(".").map(Number);
  if (v4.length === 4 && v4.every((n) => Number.isInteger(n) && n >= 0 && n <= 255) && /^[\d.]+$/.test(h)) {
    const [a, b] = v4;
    return a === 0 || a === 10 || a === 127 || (a === 169 && b === 254) || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || h === "255.255.255.255";
  }
  return !h.includes(".") || h === "localhost" || h.endsWith(".localhost") || h.endsWith(".local");
}

/** Read one link: null when the text has none (an ordinary search or paste). */
export function parseLink(text: string): Parsed {
  const found = /https?:\/\/[^\s<>"'`]+/i.exec(text);
  if (!found) return null;
  const raw = found[0].replace(/[),.;:!?]+$/, "");
  if (raw.length > 2048) return { error: "Слишком длинная ссылка" };
  let u: URL;
  try {
    u = new URL(raw);
  } catch {
    return { error: NOT_A_LINK };
  }
  if (u.protocol !== "https:" && u.protocol !== "http:") return { error: NOT_A_LINK };
  if (u.username || u.password) return { error: "Ссылки с логином и паролем не поддерживаются" };
  const host = u.hostname.toLowerCase().replace(/\.$/, "");
  if (!host || localHost(host)) return { error: LAN };
  const bare = host.replace(/^(www|m)\./, "");
  const parts = u.pathname.split("/").filter(Boolean);

  if (bare === "music.youtube.com" || bare === "youtube.com" || bare === "youtube-nocookie.com" || bare === "youtu.be") {
    let id: string | null = null;
    if (bare === "youtu.be") id = parts[0] ?? null;
    else if (parts[0] === "watch") id = u.searchParams.get("v");
    else if (parts[0] === "shorts" || parts[0] === "live" || parts[0] === "embed") id = parts[1] ?? null;
    if (id && VIDEO_ID.test(id)) {
      return { url: `https://www.youtube.com/watch?v=${id}`, site: bare === "music.youtube.com" ? "YouTube Music" : "YouTube", youtube: true };
    }
    if (parts[0] === "playlist") return { error: PLAYLIST };
    if (parts[0] && (parts[0].startsWith("@") || ["channel", "c", "user"].includes(parts[0]))) return { error: CHANNEL };
    return { error: "Не похоже на ссылку на видео YouTube" };
  }
  if (bare === "soundcloud.com") {
    if (parts.includes("sets")) return { error: PLAYLIST };
    if (parts.length < 2) return { error: CHANNEL };
    return { url: `${u.origin}${u.pathname}`, site: "SoundCloud", youtube: false };
  }
  if ((bare === "bandcamp.com" || bare.endsWith(".bandcamp.com")) && parts[0] === "album") {
    return { error: "Это альбом — вставьте ссылку на один трек" };
  }
  return { url: u.href, site: siteLabel(bare), youtube: false };
}

/** A link short enough for a line: "youtube.com/watch?v=dQw4…". */
export function shortUrl(url: string, max = 42): string {
  const s = url.replace(/^https?:\/\/(www\.|m\.)?/i, "");
  return s.length > max ? `${s.slice(0, max - 1)}…` : s;
}

/** A download's id: "link-<time>-<4 random>", only safe characters. */
export function linkId(now = Date.now(), rnd = Math.random()): string {
  const tail = Math.floor(rnd * 36 ** 4)
    .toString(36)
    .padStart(4, "0");
  return `link-${now.toString(36)}-${tail}`;
}

/** A deck as the link buttons see it. */
export interface DeckSeen {
  loaded: boolean;
  playing: boolean;
  /** The track on it. */
  title: string | null;
  /** A download already on its way to it. */
  incoming?: string | null;
}

/** The button for one deck. */
export interface DeckChoice {
  deck: number;
  label: string;
  disabled: boolean;
  /** It would replace a track. */
  replaces: boolean;
}

const LETTERS = ["A", "B", "C", "D"];

/** A button per deck shown: empty decks take a download, a paused one
 * with a track takes it in its place (a warning), playing ones, the
 * sandbox's and Automix's / karaoke's A and B do not. */
export function deckChoices(decks: DeckSeen[], shown: number, sandbox: number | null, busyAB: string | null): DeckChoice[] {
  return decks.slice(0, shown).map((d, deck) => {
    const x = LETTERS[deck];
    if (d.playing) return { deck, label: `${x} играет`, disabled: true, replaces: false };
    if (sandbox === deck) return { deck, label: `${x} в Sandbox`, disabled: true, replaces: false };
    if (busyAB && deck < 2) return { deck, label: `${x} — ${busyAB}`, disabled: true, replaces: false };
    if (d.incoming) return { deck, label: `${x} — ждёт «${d.incoming}»`, disabled: true, replaces: false };
    if (d.loaded) return { deck, label: `На деку ${x} — заменит «${d.title ?? "трек"}»`, disabled: false, replaces: true };
    return { deck, label: `На деку ${x}`, disabled: false, replaces: false };
  });
}

/** Some deck can take a download without replacing anything. */
export function hasFreeDeck(choices: DeckChoice[]): boolean {
  return choices.some((c) => !c.disabled && !c.replaces);
}
