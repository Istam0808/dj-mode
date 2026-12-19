//! A track by link: which links are taken (one track, a public site),
//! what yt-dlp is asked, what the download is called, why it failed, and
//! which deck it may go on when it is done. All pure, for the tests.

use std::ffi::OsString;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;

use serde_json::Value;
use url::{Host, Url};

/// A link as it is handed to yt-dlp.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub url: String,
    /// "YouTube", "SoundCloud"… or the site's name.
    pub site: String,
    pub youtube: bool,
}

const NOT_A_LINK: &str = "Это не ссылка — нужна ссылка вида https://…";
const PLAYLIST: &str = "Это плейлист — вставьте ссылку на один трек";
const CHANNEL: &str = "Это канал — вставьте ссылку на один трек";

/// Check a pasted link and make it canonical: one track (a YouTube link
/// loses its playlist and start time), never an address on the local
/// network or with a password in it.
pub fn check_link(raw: &str) -> Result<Link, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Вставьте ссылку".into());
    }
    if s.len() > 2048 {
        return Err("Слишком длинная ссылка".into());
    }
    let lower = s.to_ascii_lowercase();
    if s.chars().any(|c| c.is_whitespace() || c.is_control() || "\"<>`".contains(c))
        || !(lower.starts_with("https://") || lower.starts_with("http://"))
    {
        return Err(NOT_A_LINK.into());
    }
    let u = Url::parse(s).map_err(|_| NOT_A_LINK.to_string())?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err("Ссылки с логином и паролем не поддерживаются".into());
    }
    let host = match u.host() {
        Some(Host::Domain(d)) => d.to_ascii_lowercase(),
        Some(Host::Ipv4(ip)) if !local_v4(ip) => ip.to_string(),
        Some(Host::Ipv6(ip)) if !local_v6(ip) => ip.to_string(),
        Some(_) => return Err(LAN.into()),
        None => return Err(NOT_A_LINK.into()),
    };
    let host = host.trim_end_matches('.');
    if !host.contains('.') || host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return Err(LAN.into());
    }
    let bare = host.strip_prefix("www.").or(host.strip_prefix("m.")).unwrap_or(host);
    let parts: Vec<&str> = u.path_segments().map(|p| p.filter(|s| !s.is_empty()).collect()).unwrap_or_default();

    if let Some(music) = youtube_host(bare) {
        let site = if music { "YouTube Music" } else { "YouTube" };
        let id: Option<String> = if bare == "youtu.be" {
            parts.first().map(|p| p.to_string())
        } else if parts.first() == Some(&"watch") {
            u.query_pairs().find(|(k, _)| k == "v").map(|(_, v)| v.into_owned())
        } else if matches!(parts.first(), Some(&("shorts" | "live" | "embed"))) {
            parts.get(1).map(|p| p.to_string())
        } else {
            None
        };
        if let Some(id) = id.filter(|i| video_id(i)) {
            return Ok(Link { url: format!("https://www.youtube.com/watch?v={id}"), site: site.into(), youtube: true });
        }
        return Err(match parts.first() {
            Some(&"playlist") => PLAYLIST,
            Some(p) if p.starts_with('@') || matches!(*p, "channel" | "c" | "user") => CHANNEL,
            _ => "Не похоже на ссылку на видео YouTube",
        }
        .into());
    }
    if bare == "soundcloud.com" {
        if parts.contains(&"sets") {
            return Err(PLAYLIST.into());
        }
        if parts.len() < 2 {
            return Err(CHANNEL.into());
        }
        let mut url = u.clone();
        url.set_query(None);
        url.set_fragment(None);
        return Ok(Link { url: url.into(), site: "SoundCloud".into(), youtube: false });
    }
    if (bare == "bandcamp.com" || bare.ends_with(".bandcamp.com")) && parts.first() == Some(&"album") {
        return Err("Это альбом — вставьте ссылку на один трек".into());
    }
    Ok(Link { url: u.into(), site: site_label(bare), youtube: false })
}

const LAN: &str = "Это адрес в локальной сети — такие ссылки не скачиваются";

fn local_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast()
}

fn local_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    // fc00::/7 is the private range, fe80::/10 the link's own.
    ip.is_loopback() || ip.is_unspecified() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
}

/// A YouTube address (true: YouTube Music).
fn youtube_host(bare: &str) -> Option<bool> {
    match bare {
        "music.youtube.com" => Some(true),
        "youtube.com" | "youtube-nocookie.com" | "youtu.be" => Some(false),
        _ => None,
    }
}

fn video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn site_label(bare: &str) -> String {
    match bare {
        "music.youtube.com" => "YouTube Music".into(),
        "youtube.com" | "youtu.be" | "youtube-nocookie.com" => "YouTube".into(),
        h if h == "soundcloud.com" || h.ends_with(".soundcloud.com") => "SoundCloud".into(),
        h if h == "bandcamp.com" || h.ends_with(".bandcamp.com") => "Bandcamp".into(),
        "vimeo.com" => "Vimeo".into(),
        "mixcloud.com" => "Mixcloud".into(),
        h => h.into(),
    }
}

/// A download's id: it names the files, so nothing but safe characters.
pub fn job_id_ok(id: &str) -> bool {
    (1..=48).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// What yt-dlp is to fetch.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A song of the catalogue, looked for on YouTube (seconds: its length,
    /// to tell it from a live take or a video with a long intro).
    Search { query: String, duration: Option<u32> },
    /// A link the user pasted (already checked).
    Link(String),
}

/// The start of a download's file names: `djmode-<id>.`
pub fn temp_prefix(id: &str) -> String {
    format!("djmode-{id}.")
}

/// yt-dlp's arguments. The user's own yt-dlp settings stay in force
/// (cookies, a proxy: how YouTube trouble gets fixed); the name and the
/// prints given here override theirs. The file gets a plain temporary name
/// (found by it, whatever code page the console has), metadata comes as
/// ASCII-escaped JSON, and the target is always last, after "--".
pub fn ytdlp_args(t: &Target, dir: &Path, id: &str, ffmpeg: Option<&Path>) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    let mut push = |s: &str| a.push(s.into());
    for s in ["--newline", "--no-colors", "--progress", "--no-mtime", "--no-simulate", "--no-playlist", "--max-filesize", "500M"] {
        push(s);
    }
    push("--print");
    push("before_dl:DJMODE-META %(.{id,title,track,artist,creator,album,uploader,channel,duration,is_live,playlist_count,webpage_url_domain,extractor_key})j");
    push("--print");
    push("after_move:DJMODE-PATH %(filepath)j");
    // '%' in a folder name would read as part of yt-dlp's name pattern.
    let folder = dir.to_string_lossy().replace('%', "%%");
    let sep = std::path::MAIN_SEPARATOR;
    let folder = folder.trim_end_matches(['/', '\\']);
    a.push("-o".into());
    a.push(format!("{folder}{sep}{}%(ext)s", temp_prefix(id)).into());
    // The library plays AAC in MP4 and MP3 as they are; only ffmpeg turns
    // anything else into them.
    match ffmpeg {
        Some(f) => {
            for s in ["-f", "bestaudio[ext=m4a]/bestaudio", "-x", "--audio-format", "m4a", "--ffmpeg-location"] {
                a.push(s.into());
            }
            a.push(f.as_os_str().to_owned());
        }
        None => {
            a.push("-f".into());
            a.push("bestaudio[ext=m4a]/bestaudio[ext=mp3]".into());
        }
    }
    match t {
        Target::Link(url) => {
            for s in ["--playlist-items", "1", "--match-filters", "!is_live & duration <? 10800", "--"] {
                a.push(s.into());
            }
            a.push(url.into());
        }
        Target::Search { query, duration } => {
            let filter = match duration {
                Some(d) if *d > 30 => format!("!is_live & duration >? {} & duration <? {}", d - 15, d + 30),
                _ => "!is_live & duration <? 900".into(),
            };
            for s in ["--max-downloads", "1", "--match-filters", &filter, "--"] {
                a.push(s.into());
            }
            a.push(format!("ytsearch5:{query} audio").into());
        }
    }
    a
}

fn field<'a>(meta: Option<&'a Value>, k: &str) -> &'a str {
    meta.and_then(|m| m.get(k)).and_then(Value::as_str).map(str::trim).unwrap_or("")
}

/// Words in brackets that are about the video, not the song.
const NOISE: &[&str] = &["official", "video", "audio", "lyric", "visuali", "clip", "клип", "премьер", "официальн", "текст", "hd", "hq", "4k", "mv"];
/// …unless they name a version of the song.
const VERSION: &[&str] = &["remix", "mix", "edit", "bootleg", "dub", "vip", "version", "rework", "feat", "ft.", "instrumental"];

/// A video's title without "(Official Video)", "[HD]", "| Label".
fn clean_title(title: &str) -> String {
    let mut out = String::new();
    let mut rest = title;
    while let Some(i) = rest.find(['(', '[', '【']) {
        let open = rest[i..].chars().next().unwrap_or('(');
        let close = match open {
            '(' => ')',
            '[' => ']',
            _ => '】',
        };
        let Some(j) = rest[i..].find(close).map(|j| i + j) else { break };
        let inner = rest[i + open.len_utf8()..j].to_lowercase();
        let words: Vec<&str> = inner.split(|c: char| !c.is_alphanumeric() && c != '.').filter(|w| !w.is_empty()).collect();
        let noise = NOISE.iter().any(|n| words.iter().any(|w| w.starts_with(n)));
        let version = VERSION.iter().any(|v| inner.contains(v));
        out.push_str(&rest[..i]);
        if version || !noise {
            out.push_str(&rest[i..j + close.len_utf8()]);
        }
        rest = &rest[j + close.len_utf8()..];
    }
    out.push_str(rest);
    for cut in [" | ", " // "] {
        if let Some(i) = out.find(cut) {
            out.truncate(i);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Artist and title for a download by link: the site's own fields when it
/// has them ("artist", "track"), else read from the video's title
/// ("Artist - Title (Official Video)"), else the channel and the title.
pub fn guess_tags(meta: Option<&Value>, site: &str) -> (String, String) {
    let track = field(meta, "track");
    let artist = [field(meta, "artist"), field(meta, "creator")].into_iter().find(|a| !a.is_empty()).unwrap_or("");
    if !track.is_empty() && !artist.is_empty() {
        let first = artist.split(", ").next().unwrap_or(artist);
        return (first.to_string(), track.to_string());
    }
    let title = clean_title(field(meta, "title"));
    for sep in [" - ", " – ", " — ", " ~ ", " | "] {
        if let Some((a, t)) = title.split_once(sep) {
            let (a, t) = (a.trim(), t.trim());
            if (1..=60).contains(&a.chars().count()) && !t.is_empty() {
                return (a.to_string(), t.to_string());
            }
        }
    }
    let channel = [field(meta, "uploader"), field(meta, "channel")].into_iter().find(|c| !c.is_empty()).unwrap_or("");
    let channel = channel.strip_suffix(" - Topic").unwrap_or(channel);
    let channel = channel.strip_suffix("VEVO").unwrap_or(channel).trim();
    let channel = channel.strip_suffix("Official").unwrap_or(channel).trim();
    if title.is_empty() {
        return (channel.to_string(), format!("Трек с {site}"));
    }
    (channel.to_string(), title)
}

/// How a download ended, for the message.
pub struct Outcome<'a> {
    /// yt-dlp's ERROR lines.
    pub errors: &'a [String],
    /// Something did not pass the length / live filter.
    pub filtered: bool,
    pub search: bool,
    pub ffmpeg: bool,
}

/// Why a download failed, in words.
pub fn explain(o: &Outcome) -> String {
    let last = o.errors.last().map(String::as_str).unwrap_or("");
    let has = |words: &[&str]| words.iter().any(|w| last.contains(w));
    let msg = if has(&["Unsupported URL"]) {
        "Этот сайт yt-dlp не поддерживает"
    } else if has(&["Video unavailable", "Private video", "removed", "not available in your country"]) {
        "Видео недоступно: удалено, скрыто или закрыто в вашей стране"
    } else if has(&["confirm your age", "age-restricted", "Age-restricted"]) {
        "Видео с возрастным ограничением — без входа в аккаунт его не скачать"
    } else if has(&["not a bot", "Sign in to confirm"]) {
        "YouTube просит подтвердить, что это не робот: обновите yt-dlp (yt-dlp -U) или попробуйте позже"
    } else if has(&["Requested format is not available"]) && !o.ffmpeg {
        "На этом сайте нет звука в M4A или MP3, а ffmpeg не найден: поставьте его (brew install ffmpeg / winget install ffmpeg)"
    } else if has(&["HTTP Error 403", "nsig", "Signature extraction", "JavaScript runtime"]) {
        "yt-dlp не справился с YouTube — обновите его (brew upgrade yt-dlp / winget upgrade yt-dlp); новым версиям для YouTube нужен Deno"
    } else if has(&["HTTP Error 429"]) {
        "Сайт временно ограничил скачивание — попробуйте позже"
    } else if has(&["Unable to download webpage", "timed out", "getaddrinfo", "Failed to resolve", "No route to host"]) {
        "Нет связи с сайтом — проверьте интернет"
    } else if has(&["No space left"]) {
        "На диске нет места"
    } else if has(&["already been recorded in the archive"]) {
        "yt-dlp пропустил ссылку: она уже есть в его архиве загрузок (download-archive в настройках yt-dlp)"
    } else if has(&["larger than max-filesize", "File is larger"]) {
        "Файл больше 500 МБ — не скачано"
    } else if o.filtered && !o.search {
        "Не скачано: это прямая трансляция или запись длиннее 3 часов"
    } else if o.filtered {
        "На YouTube не нашлось записи подходящей длины"
    } else if !last.is_empty() {
        return format!("yt-dlp: {last}");
    } else {
        "yt-dlp не смог скачать этот трек"
    };
    msg.into()
}

/// A deck as it is when a download finishes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DeckNow {
    /// The window shows it.
    pub shown: bool,
    pub playing: bool,
    pub loaded: bool,
    /// Sandbox, Automix, karaoke or the scheduler has it.
    pub reserved: bool,
    /// Something else was loaded on it (or it was emptied) since the
    /// download started.
    pub touched: bool,
}

/// Where a finished download may go (`wanted`: the deck chosen; none: "a
/// free one"). Never a playing or reserved deck; a deck with a track only
/// when it was chosen knowingly and nobody has loaded another since. Else
/// the first empty deck, else none: the library.
pub fn deck_for(wanted: Option<usize>, decks: &[DeckNow]) -> Option<usize> {
    let free = |d: &DeckNow| d.shown && !d.playing && !d.reserved;
    if let Some(w) = wanted {
        if decks.get(w).is_some_and(|d| free(d) && (!d.loaded || !d.touched)) {
            return Some(w);
        }
    }
    decks.iter().position(|d| free(d) && !d.loaded)
}

/// File types the decks play, from a download.
pub fn playable(ext: &str) -> bool {
    matches!(ext.to_ascii_lowercase().as_str(), "m4a" | "mp4" | "mp3" | "aac" | "flac" | "wav" | "ogg" | "oga" | "aif" | "aiff" | "caf")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn ok(s: &str) -> String {
        check_link(s).unwrap_or_else(|e| panic!("{s}: {e}")).url
    }

    fn err(s: &str) -> String {
        check_link(s).expect_err(s)
    }

    #[test]
    fn links_are_checked_and_made_canonical() {
        let yt = "https://www.youtube.com/watch?v=abcDEF12_-3";
        assert_eq!(ok("https://youtu.be/abcDEF12_-3?si=xyz&t=40"), yt);
        assert_eq!(ok("  https://www.youtube.com/watch?v=abcDEF12_-3&list=PL123&index=4&t=1m  "), yt);
        assert_eq!(ok("https://m.youtube.com/watch?feature=share&v=abcDEF12_-3"), yt);
        assert_eq!(ok("https://youtube.com/shorts/abcDEF12_-3?feature=share"), yt);
        assert_eq!(ok("https://www.youtube.com/live/abcDEF12_-3"), yt);
        assert_eq!(ok("http://www.youtube-nocookie.com/embed/abcDEF12_-3"), yt);
        let music = check_link("https://music.youtube.com/watch?v=abcDEF12_-3&list=RD").unwrap();
        assert_eq!((music.url.as_str(), music.site.as_str(), music.youtube), (yt, "YouTube Music", true));
        assert_eq!(err("https://www.youtube.com/playlist?list=PL123"), PLAYLIST);
        assert_eq!(err("https://www.youtube.com/@someone"), CHANNEL);
        assert_eq!(err("https://www.youtube.com/channel/UC123"), CHANNEL);
        assert_eq!(err("https://www.youtube.com/watch?v=short"), "Не похоже на ссылку на видео YouTube");
        assert_eq!(ok("https://soundcloud.com/kora/night-drive?utm_source=x#t=1"), "https://soundcloud.com/kora/night-drive");
        assert_eq!(err("https://soundcloud.com/kora/sets/summer"), PLAYLIST);
        assert_eq!(err("https://soundcloud.com/kora"), CHANNEL);
        assert_eq!(err("https://kora.bandcamp.com/album/coast"), "Это альбом — вставьте ссылку на один трек");
        assert_eq!(check_link("https://kora.bandcamp.com/track/harbour").unwrap().site, "Bandcamp");
        assert_eq!(check_link("https://vimeo.com/12345").unwrap().site, "Vimeo");
        let other = check_link("http://example.org/a/b?c=d").unwrap();
        assert_eq!((other.url.as_str(), other.site.as_str(), other.youtube), ("http://example.org/a/b?c=d", "example.org", false));
        for s in ["file:///etc/passwd", "javascript:alert(1)", "ftp://x.org/a", "https://you tube.com/x", "youtube.com/watch?v=abcDEF12_-3", "https://a.org/\"x"] {
            assert_eq!(err(s), NOT_A_LINK, "{s}");
        }
        assert_eq!(err(""), "Вставьте ссылку");
        assert_eq!(err("https://user:pw@youtube.com/watch?v=abcDEF12_-3"), "Ссылки с логином и паролем не поддерживаются");
        for s in ["http://localhost:8080/a", "http://127.0.0.1/a", "http://192.168.1.5/a", "http://10.0.0.2/x", "http://172.20.1.1/", "http://[::1]/", "http://0.0.0.0/", "http://printer/", "http://nas.local/x"] {
            assert_eq!(err(s), LAN, "{s}");
        }
        assert_eq!(err(&format!("https://a.org/{}", "x".repeat(2100))), "Слишком длинная ссылка");
    }

    #[test]
    fn job_ids_are_safe() {
        assert!(job_id_ok("3135556") && job_id_ok("link-m4x2k1-a9z0"));
        assert!(!job_id_ok("") && !job_id_ok("../x") && !job_id_ok("a b") && !job_id_ok(&"a".repeat(49)) && !job_id_ok("ab%c"));
    }

    fn meta(json: &str) -> Value {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn titles_become_artist_and_title() {
        let g = |j: &str| guess_tags(Some(&meta(j)), "youtube.com");
        assert_eq!(g(r#"{"title":"Kora - Night Drive (Official Video)","uploader":"KoraVEVO"}"#), ("Kora".into(), "Night Drive".into()));
        assert_eq!(
            g(r#"{"title":"Kora – Night Drive (Extended Mix) [Official Audio]"}"#),
            ("Kora".into(), "Night Drive (Extended Mix)".into())
        );
        assert_eq!(g(r#"{"title":"whatever","track":"Harbour","artist":"Lumen, Kora"}"#), ("Lumen".into(), "Harbour".into()));
        assert_eq!(g(r#"{"title":"Harbour","uploader":"Lumen - Topic"}"#), ("Lumen".into(), "Harbour".into()));
        assert_eq!(g(r#"{"title":"Артист — Песня (Премьера клипа, 2024)"}"#), ("Артист".into(), "Песня".into()));
        assert_eq!(g(r#"{"title":"Kora - Night Drive (feat. Lumen) | Label Records"}"#), ("Kora".into(), "Night Drive (feat. Lumen)".into()));
        assert_eq!(g(r#"{"title":"Night Drive [HD]","channel":"Kora Official"}"#), ("Kora".into(), "Night Drive".into()));
        assert_eq!(guess_tags(None, "youtube.com"), ("".into(), "Трек с youtube.com".into()));
    }

    #[test]
    fn yt_dlp_errors_read_in_russian() {
        let say = |e: &str, filtered: bool, search: bool, ffmpeg: bool| {
            let errors = if e.is_empty() { vec![] } else { vec!["[x] something".to_string(), e.to_string()] };
            explain(&Outcome { errors: &errors, filtered, search, ffmpeg })
        };
        assert_eq!(say("Unsupported URL: https://a.org", false, false, true), "Этот сайт yt-dlp не поддерживает");
        assert!(say("[youtube] x: Video unavailable", false, false, true).starts_with("Видео недоступно"));
        assert!(say("Sign in to confirm you’re not a bot", false, false, true).contains("не робот"));
        assert!(say("Requested format is not available", false, false, false).contains("ffmpeg не найден"));
        assert!(say("Requested format is not available", false, false, true).starts_with("yt-dlp:"), "with ffmpeg it is something else");
        assert!(say("unable to download video data: HTTP Error 403: Forbidden", false, false, true).contains("обновите"));
        assert!(say("HTTP Error 429: Too Many Requests", false, false, true).contains("попробуйте позже"));
        assert!(say("Unable to download webpage: timed out", false, false, true).contains("интернет"));
        assert_eq!(say("", true, false, true), "Не скачано: это прямая трансляция или запись длиннее 3 часов");
        assert_eq!(say("", true, true, true), "На YouTube не нашлось записи подходящей длины");
        assert_eq!(say("Something new", false, false, true), "yt-dlp: Something new");
        assert_eq!(say("", false, false, true), "yt-dlp не смог скачать этот трек");
    }

    #[test]
    fn yt_dlp_gets_safe_arguments() {
        let text = |a: Vec<OsString>| a.into_iter().map(|s| s.to_string_lossy().into_owned()).collect::<Vec<_>>();
        let dir = PathBuf::from("/tmp/100% sure");
        let link = text(ytdlp_args(&Target::Link("https://www.youtube.com/watch?v=abcDEF12_-3".into()), &dir, "x", None));
        assert_eq!(link[link.len() - 2..], ["--", "https://www.youtube.com/watch?v=abcDEF12_-3"]);
        let at = |a: &[String], k: &str| a[a.iter().position(|s| s == k).unwrap_or_else(|| panic!("{k}")) + 1].clone();
        assert_eq!(at(&link, "--playlist-items"), "1");
        assert_eq!(at(&link, "--match-filters"), "!is_live & duration <? 10800");
        assert_eq!(at(&link, "-f"), "bestaudio[ext=m4a]/bestaudio[ext=mp3]");
        assert_eq!(at(&link, "-o"), format!("/tmp/100%% sure{}djmode-x.%(ext)s", std::path::MAIN_SEPARATOR));
        assert!(link.contains(&"--no-simulate".to_string()) && !link.contains(&"--max-downloads".to_string()));

        let search = Target::Search { query: "Kora - Night Drive".into(), duration: Some(201) };
        let s = text(ytdlp_args(&search, Path::new("/m"), "77", Some(Path::new("/opt/ffmpeg"))));
        assert_eq!(s.last().unwrap(), "ytsearch5:Kora - Night Drive audio");
        assert_eq!(at(&s, "--max-downloads"), "1");
        assert_eq!(at(&s, "--match-filters"), "!is_live & duration >? 186 & duration <? 231");
        assert_eq!(at(&s, "--ffmpeg-location"), "/opt/ffmpeg");
        assert_eq!(at(&s, "--audio-format"), "m4a");
        let short = text(ytdlp_args(&Target::Search { query: "a".into(), duration: None }, Path::new("/m"), "7", None));
        assert_eq!(at(&short, "--match-filters"), "!is_live & duration <? 900");
    }

    #[test]
    fn a_finished_download_never_lands_on_a_busy_deck() {
        let d = |playing, loaded, touched| DeckNow { shown: true, playing, loaded, touched, reserved: false };
        let empty = d(false, false, false);
        assert_eq!(deck_for(Some(0), &[d(true, true, false), empty]), Some(1), "a playing deck: another, empty one");
        assert_eq!(deck_for(Some(0), &[d(false, true, true), empty]), Some(1), "something else was put there meanwhile");
        assert_eq!(deck_for(Some(0), &[d(false, true, false), empty]), Some(0), "chosen with its track, untouched");
        assert_eq!(deck_for(Some(1), &[empty, empty]), Some(1));
        let reserved = DeckNow { reserved: true, ..empty };
        assert_eq!(deck_for(Some(0), &[reserved, reserved, empty, empty]), Some(2));
        let hidden = DeckNow { shown: false, ..empty };
        assert_eq!(deck_for(Some(0), &[reserved, reserved, hidden, hidden]), None);
        assert_eq!(deck_for(None, &[d(false, true, false), d(true, true, false)]), None, "a free deck means an empty one");
        assert_eq!(deck_for(None, &[d(false, true, false), empty]), Some(1));
        assert_eq!(deck_for(Some(7), &[empty]), Some(0));
        assert!(playable("M4A") && playable("mp3") && !playable("webm") && !playable("opus"));
    }
}
