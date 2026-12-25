//! The action language: what a key, a pad or a controller button does.
//!
//! A script is one or more actions separated by `;`:
//!
//! ```text
//! play                                  play / pause the control's deck
//! B cue                                 deck B (also A, other)
//! if shift then hotcue_delete 1 else hotcue 1
//! if playing then (pause; jump back) else play
//! volume +5                             a sign makes a number relative…
//! crossfader to -50                     …`to` makes it absolute
//! loop 1/4
//! if held 500ms then loop_exit else loop
//! if A playing and not B playing then B sync
//! ```
//!
//! Levels are in percent (volume 0…100, EQ and crossfader −100…100, tempo
//! in % of speed), gain in dB, key in semitones, loops and jumps in beats.
//! Without a number, a fader or knob gives its position and an encoder its
//! movement.

use std::fmt;

/// Which deck an action is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeckRef {
    /// The deck of the key, pad or control.
    This,
    Other,
    Fixed(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    /// A number; `rel`: written with a sign (relative, or a direction).
    Num { v: f64, rel: bool },
    /// A number after `to`.
    To(f64),
    Word(String),
}

impl Arg {
    pub fn num(&self) -> Option<f64> {
        match self {
            Arg::Num { v, .. } | Arg::To(v) => Some(*v),
            Arg::Word(_) => None,
        }
    }

    pub fn word(&self) -> Option<&str> {
        match self {
            Arg::Word(w) => Some(w),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub deck: DeckRef,
    pub verb: &'static Verb,
    pub args: Vec<Arg>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    Call(Call),
    If { cond: Cond, then: Box<Stmt>, other: Option<Box<Stmt>> },
    Seq(Vec<Stmt>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

impl Cmp {
    pub fn test(self, a: f64, b: f64) -> bool {
        const E: f64 = 1e-9;
        match self {
            Cmp::Eq => (a - b).abs() < E,
            Cmp::Ne => (a - b).abs() >= E,
            Cmp::Lt => a < b - E,
            Cmp::Gt => a > b + E,
            Cmp::Le => a <= b + E,
            Cmp::Ge => a >= b - E,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Query {
    Builtin(&'static QueryDef),
    /// A variable of the DJ's own (0 until set).
    Var(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cond {
    Or(Vec<Cond>),
    And(Vec<Cond>),
    Not(Box<Cond>),
    Test { deck: DeckRef, query: Query, arg: Option<f64>, cmp: Option<(Cmp, f64)> },
}

/// What arguments a verb takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sig {
    Bare,
    /// `on`, `off` or `toggle` (the default).
    Switch,
    /// A level in user units: `N`, `+N`, `-N`, `to N`; none: the control's
    /// position or movement.
    Level,
    /// A slot number 1…max, then optionally a word from `words`.
    Index(usize),
    /// A slot number 1…max, then `on`, `off` or `toggle`.
    IndexSwitch(usize),
    /// Beats (fractions allowed); none: the deck's size.
    Beats,
    /// A signed number of beats, `back` or `forward`.
    Jump,
    /// `up`, `down` or a number; none: an encoder's direction.
    Size,
    /// One of the words.
    Words(&'static [&'static str]),
    /// An optional number (its meaning is in the help).
    OptNum,
    /// A variable name, then a number (`set`, `cycle`) or nothing.
    VarNum,
    VarOnly,
    /// A stem's name, then `on`, `off`, `toggle` or a level; none: toggle
    /// (a fader or knob: its position).
    Stem,
    /// One of the words, then `on`, `off` or `toggle`.
    WordSwitch(&'static [&'static str]),
}

#[derive(Debug, PartialEq)]
pub struct Verb {
    pub name: &'static str,
    pub sig: Sig,
    /// For levels: range in user units, and user units per engine unit
    /// (100 for percent).
    pub range: (f64, f64),
    pub per: f64,
    /// Works on the mix as a whole (a deck before it is ignored).
    pub global: bool,
    pub group: &'static str,
    pub help: &'static str,
}

const fn v(name: &'static str, sig: Sig, group: &'static str, help: &'static str) -> Verb {
    Verb { name, sig, range: (0.0, 0.0), per: 1.0, global: false, group, help }
}

const fn level(name: &'static str, lo: f64, hi: f64, per: f64, global: bool, group: &'static str, help: &'static str) -> Verb {
    Verb { name, sig: Sig::Level, range: (lo, hi), per, global, group, help }
}

const fn g(name: &'static str, sig: Sig, group: &'static str, help: &'static str) -> Verb {
    Verb { name, sig, range: (0.0, 0.0), per: 1.0, global: true, group, help }
}

const DECK: &str = "Дека";
const LOOPS: &str = "Кью и лупы";
const MIX: &str = "Микшер";
const FX: &str = "Эффекты";
const UI: &str = "Браузер и пэды";
const VARS: &str = "Переменные";
const SYNC: &str = "Синхронизация";
const STEMS: &str = "Стемы";
const VIDEO: &str = "Видео";
const KARAOKE: &str = "Караоке";
const AUTO: &str = "Расписание";
const SCRATCH: &str = "Скретч";
const ANNOUNCE: &str = "Анонс";

/// Video effects, as the window has them.
pub const VIDEO_FX: &[&str] = crate::video::EFFECTS;

/// Stem names, in the engine's order.
pub const STEM_NAMES: &[&str] = &dj_engine::stems::NAMES;
pub const STEM_PRESETS: &[&str] = &["all", "acapella", "instrumental", "drums", "no_drums"];

pub const PAD_PAGES: &[&str] = &["cues", "cueloop", "keycue", "roll", "loop", "saved", "jump", "slicer", "sampler", "scratch", "scratch_bank", "user", "next", "prev"];

pub static VERBS: &[Verb] = &[
    v("play", Sig::Switch, DECK, "Play / пауза (on — играть, off — пауза)"),
    v("pause", Sig::Bare, DECK, "Пауза"),
    v("stop", Sig::Bare, DECK, "Стоп и возврат к кью-точке"),
    v("cue", Sig::Bare, DECK, "CUE: на паузе ставит точку, держать — прослушка, отпустить — назад"),
    v("sync", Sig::Switch, DECK, "SYNC: темп и доли по ведущей деке"),
    v("quantize", Sig::Switch, DECK, "Квантайз: кью, лупы и прыжки по долям"),
    v("keylock", Sig::Switch, DECK, "Key Lock: тональность не меняется с темпом"),
    v("slip", Sig::Switch, DECK, "Slip: трек идёт дальше под скретчем, лупами и кью"),
    v("metronome", Sig::Switch, DECK, "Метроном по сетке"),
    v("vinyl", Sig::Switch, DECK, "Джог как винил (скретч) или как CD (подгонка)"),
    level("tempo", -100.0, 100.0, 100.0, false, DECK, "Темп в %: tempo 0 — сброс, +0.1 — чуть быстрее; фейдер — в пределах диапазона деки"),
    v("bend", Sig::OptNum, DECK, "Подгонка, пока держишь: bend -4 — медленнее на 4 %, bend 4 — быстрее"),
    level("key", -12.0, 12.0, 1.0, false, DECK, "Тональность в полутонах: key 0 — сброс, key +1"),
    v("jog", Sig::OptNum, DECK, "Джог-колесо (энкодер): со «touch» — скретч, без — подгонка; число — шагов на оборот (512)"),
    v("touch", Sig::Bare, DECK, "Касание джога, пока держишь (в режиме винила — скретч)"),
    v("phrase_sync", Sig::Bare, DECK, "Фраза: встать в ту же 8-тактовую фразу, что другая играющая дека"),
    v("link_tracks", Sig::Switch, DECK, "Связать трек деки с треком на деке напротив — в «Подборе» он будет первым; повторно — убрать связь (link_tracks on / off)"),
    v("hotcue", Sig::Index(dj_engine::HOT_CUES), LOOPS, "Хот-кью N: вызвать или поставить; держать в Slip — временно"),
    v("hotcue_delete", Sig::Index(dj_engine::HOT_CUES), LOOPS, "Удалить хот-кью N"),
    v("loop", Sig::Beats, LOOPS, "Луп на N долей (без числа — размер деки); повторно — выключить"),
    v("loop_in", Sig::Bare, LOOPS, "Начало лупа"),
    v("loop_out", Sig::Bare, LOOPS, "Конец лупа"),
    v("loop_exit", Sig::Bare, LOOPS, "Выйти из лупа"),
    v("reloop", Sig::Bare, LOOPS, "Вернуться в последний луп"),
    v("loop_halve", Sig::Bare, LOOPS, "Луп вдвое короче"),
    v("loop_double", Sig::Bare, LOOPS, "Луп вдвое длиннее"),
    v("loop_size", Sig::Size, LOOPS, "Размер лупа деки: up, down или число долей"),
    v("roll", Sig::Beats, LOOPS, "Луп-ролл на N долей, пока держишь"),
    v("saved_loop", Sig::Index(dj_engine::SAVED_LOOPS), LOOPS, "Сохранённый луп N: взвести (пустой слот — сохранить текущий)"),
    v("saved_loop_jump", Sig::Index(dj_engine::SAVED_LOOPS), LOOPS, "Прыгнуть в сохранённый луп N"),
    v("jump", Sig::Jump, LOOPS, "Прыжок: jump -4, jump 16, jump back / forward — на размер деки"),
    v("jump_size", Sig::Size, LOOPS, "Размер прыжка деки: up, down или число долей"),
    v("scratch", Sig::Index(8), SCRATCH, "Автоскретч с пэда N страницы SCRATCH: нажать — один раз, держать — повторять"),
    v("scratch_stop", Sig::Bare, SCRATCH, "Остановить автоскретч сразу"),
    g("scratch_over", Sig::Switch, SCRATCH, "Скретч поверх трека / вместо него"),
    g("scratch_quantize", Sig::Switch, SCRATCH, "Начинать скретч с доли"),
    v("no_reverse", Sig::Switch, SCRATCH, "Без обратного хода: тишина, пока пластинка идёт назад"),
    v("beat_hold", Sig::Switch, SCRATCH, "Держать долю: после скретча и смены темпа дека снова в доле"),
    v("clone", Sig::Bare, SCRATCH, "Копия деки напротив на эту деку: то же место и темп"),
    v("scratch_bank", Sig::Index(8), SCRATCH, "Файл с пэда N банка для скретча — на деку"),
    v("scratch_bank_back", Sig::Bare, SCRATCH, "Вернуть трек, который был до банка для скретча"),
    g("scratch_bank_next", Sig::Bare, SCRATCH, "Следующий банк для скретча"),
    g("scratch_view", Sig::Switch, SCRATCH, "Окно скретча у кроссфейдера: открыть / закрыть"),
    level("volume", 0.0, 100.0, 100.0, false, MIX, "Громкость канала, 0…100"),
    level("gain", -12.0, 12.0, 1.0, false, MIX, "Gain в дБ, −12…12"),
    level("eq_low", -100.0, 100.0, 100.0, false, MIX, "Низы: −100 (выключить)…0…100"),
    level("eq_mid", -100.0, 100.0, 100.0, false, MIX, "Середина"),
    level("eq_high", -100.0, 100.0, 100.0, false, MIX, "Верха"),
    v("kill_low", Sig::Switch, MIX, "Выключить низы / вернуть как было"),
    v("kill_mid", Sig::Switch, MIX, "Выключить середину / вернуть"),
    v("kill_high", Sig::Switch, MIX, "Выключить верха / вернуть"),
    level("filter", -100.0, 100.0, 100.0, false, MIX, "Ручка фильтра (Color FX): −100…0 (выкл)…100"),
    v("pfl", Sig::Switch, MIX, "Прослушка канала в наушниках"),
    v("xf_assign", Sig::Words(&["left", "right", "thru"]), MIX, "Сторона кроссфейдера для деки"),
    Verb { name: "stem", sig: Sig::Stem, range: (0.0, 100.0), per: 100.0, global: false, group: STEMS, help: "Стем деки: stem vocal — убрать / вернуть вокал; stem bass off; stem kick 50 — громкость 0…100; от ручки — по ручке. Стемы: vocal, melody, bass, kick, hihat" },
    v("only_stem", Sig::Words(STEM_NAMES), STEMS, "Только этот стем (only_stem vocal); повторно — все"),
    v("stems", Sig::Words(STEM_PRESETS), STEMS, "Набор: all — все, acapella — только вокал, instrumental — без вокала, drums — только ударные, no_drums — без ударных; повторно — все"),
    level("crossfader", -100.0, 100.0, 100.0, true, MIX, "Кроссфейдер: −100 (A)…0…100 (B)"),
    level("master_volume", 0.0, 120.0, 100.0, true, MIX, "Мастер, 0…120"),
    level("phones_volume", 0.0, 100.0, 100.0, true, MIX, "Громкость наушников"),
    level("phones_mix", 0.0, 100.0, 100.0, true, MIX, "Наушники: 0 — только прослушка, 100 — только мастер"),
    v("fx", Sig::IndexSwitch(dj_engine::FX_SLOTS), FX, "Эффект деки в слоте N: fx 1, fx 2 on"),
    v("fx_param", Sig::Index(2), FX, "Параметр эффекта (первый слот с эффектом): fx_param 1 — от ручки"),
    g("master_fx", Sig::IndexSwitch(dj_engine::FX_SLOTS), FX, "Мастер-эффект в слоте N"),
    v("pad", Sig::Index(8), UI, "Пэд N текущей страницы деки, пока держишь; pad 1 shift — как с Shift"),
    v("pad_page", Sig::Words(PAD_PAGES), UI, "Страница пэдов: next, prev или cues, roll, loop, saved, jump, slicer, sampler, user…"),
    v("sampler", Sig::Index(8), UI, "Пэд сэмплера N, пока держишь"),
    g("browse", Sig::OptNum, UI, "Браузер: browse +1 — вниз, -1 — вверх (энкодер — на сколько повернули)"),
    v("load", Sig::Bare, UI, "Загрузить выбранный трек на деку"),
    g("load_free", Sig::Bare, UI, "Загрузить выбранный трек на свободную деку"),
    g("layout", Sig::Words(&["simple", "normal", "live", "next"]), UI, "Раскладка окна: layout simple — просто, normal — обычная, live — выступление, next — следующая"),
    g("sandbox", Sig::Switch, MIX, "Sandbox: репетиция перехода в наушниках, пока зал слышит трек как был; sandbox off — вернуться"),
    g("broadcast", Sig::Switch, MIX, "Трансляция с сохранёнными настройками: broadcast — вкл/выкл, broadcast on / off"),
    g("video", Sig::Switch, VIDEO, "Окно видео: открыть / закрыть (video on / off)"),
    g("video_record", Sig::Switch, VIDEO, "Запись видео в файл MP4 с сохранёнными настройками: начать / остановить (video_record on / off)"),
    g("video_fx", Sig::WordSwitch(VIDEO_FX), VIDEO, "Видеоэффект: video_fx strobe; video_fx negative off. Эффекты: negative, mono, blur, strobe, shake, boom, mirror"),
    g("slides", Sig::Switch, VIDEO, "Слайды на экране видео, поверх клипов (slides on / off)"),
    g("video_transition", Sig::Bare, VIDEO, "Видеопереход на другую сторону за 2 с (видеокроссфейдер, режим «вручную»)"),
    g("karaoke_next", Sig::Bare, KARAOKE, "Следующий певец из очереди караоке (горит, когда в очереди кто-то есть)"),
    g("karaoke_skip", Sig::Bare, KARAOKE, "Закончить песню певца сейчас (горит, пока поют)"),
    g("censor", Sig::Switch, KARAOKE, "Цензура караоке — запретные слова звёздочками на экранах и тишина вместо них: вкл / выкл (censor on / off)"),
    g("singer_screen", Sig::Switch, KARAOKE, "Экран певца — окно только с текстом песни: открыть / закрыть (singer_screen on / off)"),
    g("schedule", Sig::Switch, AUTO, "Расписание событий: запустить / остановить (schedule on / off)"),
    g("announce", Sig::Index(crate::announce::MAX_PHRASES), ANNOUNCE, "Анонс: сказать в зал заготовку N из окна «АНОНС» (горит, пока звучит)"),
    g("announce_stop", Sig::Bare, ANNOUNCE, "Остановить анонс"),
    Verb { name: "video_crossfader", sig: Sig::Level, range: (0.0, 100.0), per: 100.0, global: true, group: VIDEO, help: "Видеокроссфейдер 0 (левая сторона)…100 (правая), в режиме «вручную»" },
    g("clock", Sig::Words(&["start", "stop"]), SYNC, "MIDI Clock: clock start — Start с ближайшего такта ведущей деки, clock stop — Stop"),
    v("timecode_mode", Sig::Words(&["relative", "smart", "absolute", "next"]), SYNC, "Таймкод: relative — только скорость, smart — игла переносит трек, absolute — трек всегда под иглой, next — по кругу"),
    g("shift", Sig::Bare, VARS, "Shift, пока держишь (условие: if shift then …)"),
    g("hold", Sig::VarOnly, VARS, "Переменная = 1, пока держишь: hold x"),
    g("set", Sig::VarNum, VARS, "Задать переменную: set x 2"),
    g("toggle", Sig::VarOnly, VARS, "Переключить переменную 0 ↔ 1"),
    g("cycle", Sig::VarNum, VARS, "Перебор 0, 1, …, N−1: cycle page 4"),
    g("nothing", Sig::Bare, VARS, "Ничего не делать"),
];

/// What a condition can ask.
#[derive(Debug, PartialEq)]
pub struct QueryDef {
    pub name: &'static str,
    /// Takes a number (a slot, or a time for `held`).
    pub takes: bool,
    pub help: &'static str,
}

const fn q(name: &'static str, takes: bool, help: &'static str) -> QueryDef {
    QueryDef { name, takes, help }
}

pub static QUERIES: &[QueryDef] = &[
    q("playing", false, "дека играет"),
    q("loaded", false, "на деке есть трек"),
    q("synced", false, "SYNC включён"),
    q("looping", false, "идёт луп"),
    q("slip", false, "включён Slip"),
    q("keylock", false, "включён Key Lock"),
    q("quantize", false, "включён квантайз"),
    q("pfl", false, "прослушка канала"),
    q("vinyl", false, "джог в режиме винила"),
    q("touched", false, "джог зажат"),
    q("metronome", false, "метроном"),
    q("scratching", false, "автоскретч идёт"),
    q("no_reverse", false, "включено «Без обратного хода»"),
    q("beat_hold", false, "включено «Держать долю»"),
    q("scratch_over", false, "скретч звучит поверх трека"),
    q("sandbox", false, "идёт Sandbox"),
    q("broadcast", false, "идёт трансляция"),
    q("video", false, "открыто окно видео"),
    q("video_record", false, "идёт запись видео"),
    q("karaoke", false, "поёт певец из очереди караоке"),
    q("karaoke_waiting", false, "в очереди караоке есть певцы"),
    q("singer_screen", false, "открыт экран певца"),
    q("censor", false, "включена цензура караоке"),
    q("schedule", false, "идёт расписание событий"),
    q("announcing", false, "звучит анонс"),
    q("slides", false, "слайды показаны поверх видео"),
    q("requests_waiting", false, "есть непрочитанные заявки гостей"),
    q("shift", false, "зажат Shift"),
    q("held", true, "кнопку держали дольше (held 500ms, по умолчанию 0,5 с) — решается при отпускании"),
    q("hotcue", true, "хот-кью N стоит"),
    q("saved_loop", true, "сохранённый луп N есть"),
    q("fx", true, "эффект деки N включён"),
    q("master_fx", true, "мастер-эффект N включён"),
    q("tempo", false, "темп в %"),
    q("key", false, "сдвиг тональности"),
    q("volume", false, "громкость канала 0…100"),
    q("crossfader", false, "кроссфейдер −100…100"),
    q("position", false, "позиция в треке, секунды"),
    q("remaining", false, "осталось до конца, секунды"),
    q("value", false, "положение ручки 0…100 (энкодер — шаги)"),
];

pub fn verb(name: &str) -> Option<&'static Verb> {
    VERBS.iter().find(|v| v.name == name)
}

pub fn query(name: &str) -> Option<&'static QueryDef> {
    QUERIES.iter().find(|q| q.name == name)
}

// ------------------------------------------------------------- lexing --

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Word(String),
    /// Number, written with a sign.
    Num(f64, bool),
    Semi,
    Open,
    Close,
    Cmp(Cmp),
}

impl fmt::Display for Tok {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Tok::Word(w) => write!(f, "«{w}»"),
            Tok::Num(n, _) => write!(f, "«{n}»"),
            Tok::Semi => write!(f, "«;»"),
            Tok::Open => write!(f, "«(»"),
            Tok::Close => write!(f, "«)»"),
            Tok::Cmp(_) => write!(f, "сравнение"),
        }
    }
}

/// A script error, with where it is (in characters).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ScriptError {
    pub at: usize,
    pub message: String,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (символ {})", self.message, self.at + 1)
    }
}

fn err<T>(at: usize, message: impl Into<String>) -> Result<T, ScriptError> {
    Err(ScriptError { at, message: message.into() })
}

fn lex(src: &str) -> Result<Vec<(usize, Tok)>, ScriptError> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let start = i;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let num_ahead = |j: usize| chars.get(j).is_some_and(|c| c.is_ascii_digit() || *c == '.');
        let tok = match c {
            ';' => {
                i += 1;
                Tok::Semi
            }
            '(' => {
                i += 1;
                Tok::Open
            }
            ')' => {
                i += 1;
                Tok::Close
            }
            '=' | '!' | '<' | '>' => {
                let two = chars.get(i + 1) == Some(&'=');
                i += if two { 2 } else { 1 };
                Tok::Cmp(match (c, two) {
                    ('=', true) => Cmp::Eq,
                    ('!', true) => Cmp::Ne,
                    ('<', false) => Cmp::Lt,
                    ('>', false) => Cmp::Gt,
                    ('<', true) => Cmp::Le,
                    ('>', true) => Cmp::Ge,
                    _ => return err(start, "Ожидалось сравнение: ==, !=, <, >, <=, >="),
                })
            }
            _ if c.is_ascii_digit() || c == '.' || ((c == '+' || c == '-') && num_ahead(i + 1)) => {
                let signed = c == '+' || c == '-';
                if signed {
                    i += 1;
                }
                let read = |i: &mut usize| -> Result<f64, ScriptError> {
                    let s = *i;
                    while *i < chars.len() && (chars[*i].is_ascii_digit() || chars[*i] == '.') {
                        *i += 1;
                    }
                    chars[s..*i].iter().collect::<String>().parse::<f64>().or_else(|_| err(s, "Неверное число"))
                };
                let mut n = read(&mut i)?;
                if chars.get(i) == Some(&'/') && num_ahead(i + 1) {
                    i += 1;
                    let d = read(&mut i)?;
                    if d == 0.0 {
                        return err(start, "Деление на ноль");
                    }
                    n /= d;
                }
                // Units: % is only a reminder; ms and s are times in seconds.
                let rest: String = chars[i..].iter().take_while(|c| c.is_alphabetic() || **c == '%').collect();
                match rest.as_str() {
                    "" => {}
                    "%" => i += 1,
                    "ms" => {
                        i += 2;
                        n /= 1000.0;
                    }
                    "s" => i += 1,
                    other => return err(i, format!("Непонятная единица «{other}»: можно %, ms или s")),
                }
                Tok::Num(if c == '-' { -n } else { n }, signed)
            }
            _ if c.is_alphabetic() || c == '_' => {
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                Tok::Word(chars[start..i].iter().collect())
            }
            _ => return err(start, format!("Лишний символ «{c}»")),
        };
        out.push((start, tok));
    }
    Ok(out)
}

// ------------------------------------------------------------ parsing --

struct Parser {
    toks: Vec<(usize, Tok)>,
    pos: usize,
    end: usize,
    /// How many brackets, `if`s and `not`s deep it is.
    depth: usize,
}

/// Deeper than anybody writes, and far from the end of the stack: scripts
/// also come from files and over the network.
const MAX_DEPTH: usize = 64;

const KEYWORDS: &[&str] = &["if", "then", "else", "and", "or", "not", "to"];

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|(_, t)| t)
    }

    fn at(&self) -> usize {
        self.toks.get(self.pos).map_or(self.end, |(a, _)| *a)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).map(|(_, t)| t.clone());
        self.pos += 1;
        t
    }

    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Word(x)) if x == w)
    }

    fn expect_word(&mut self, w: &str) -> Result<(), ScriptError> {
        if self.is_word(w) {
            self.pos += 1;
            Ok(())
        } else {
            err(self.at(), format!("Ожидалось «{w}»"))
        }
    }

    fn seq(&mut self) -> Result<Stmt, ScriptError> {
        let mut list = vec![self.stmt()?];
        while self.peek() == Some(&Tok::Semi) {
            self.pos += 1;
            // A trailing ";" is fine.
            if matches!(self.peek(), None | Some(Tok::Close)) {
                break;
            }
            list.push(self.stmt()?);
        }
        Ok(if list.len() == 1 { list.pop().unwrap() } else { Stmt::Seq(list) })
    }

    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Result<T, ScriptError>) -> Result<T, ScriptError> {
        if self.depth >= MAX_DEPTH {
            return err(self.at(), "Слишком много вложенных скобок и условий");
        }
        self.depth += 1;
        let out = read(self);
        self.depth -= 1;
        out
    }

    fn stmt(&mut self) -> Result<Stmt, ScriptError> {
        self.nested(Self::one_stmt)
    }

    fn one_stmt(&mut self) -> Result<Stmt, ScriptError> {
        if self.is_word("if") {
            self.pos += 1;
            let cond = self.cond()?;
            self.expect_word("then")?;
            let then = Box::new(self.stmt()?);
            let other = if self.is_word("else") {
                self.pos += 1;
                Some(Box::new(self.stmt()?))
            } else {
                None
            };
            return Ok(Stmt::If { cond, then, other });
        }
        if self.peek() == Some(&Tok::Open) {
            self.pos += 1;
            let s = self.seq()?;
            if self.next() != Some(Tok::Close) {
                return err(self.at(), "Не хватает «)»");
            }
            return Ok(s);
        }
        let deck = self.deck();
        let at = self.at();
        let name = match self.next() {
            Some(Tok::Word(w)) if !KEYWORDS.contains(&w.as_str()) => w,
            Some(t) => return err(at, format!("Ожидалось действие, а не {t}")),
            None => return err(at, "Ожидалось действие"),
        };
        let Some(verb) = verb(&name) else {
            return err(at, format!("Нет такого действия «{name}»"));
        };
        let args = self.args(verb, at)?;
        Ok(Stmt::Call(Call { deck, verb, args }))
    }

    fn deck(&mut self) -> DeckRef {
        let d = match self.peek() {
            Some(Tok::Word(w)) if w == "A" => DeckRef::Fixed(0),
            Some(Tok::Word(w)) if w == "B" => DeckRef::Fixed(1),
            Some(Tok::Word(w)) if w == "C" => DeckRef::Fixed(2),
            Some(Tok::Word(w)) if w == "D" => DeckRef::Fixed(3),
            Some(Tok::Word(w)) if w == "other" => DeckRef::Other,
            _ => return DeckRef::This,
        };
        self.pos += 1;
        d
    }

    /// The words and numbers up to the next `;`, `)`, `else` or the end.
    fn raw_args(&mut self) -> Result<Vec<(usize, Arg)>, ScriptError> {
        let mut out = Vec::new();
        loop {
            let at = self.at();
            match self.peek() {
                Some(Tok::Word(w)) if w == "to" => {
                    self.pos += 1;
                    match self.next() {
                        Some(Tok::Num(n, _)) => out.push((at, Arg::To(n))),
                        _ => return err(self.at(), "После «to» нужно число"),
                    }
                }
                Some(Tok::Word(w)) if !KEYWORDS.contains(&w.as_str()) => {
                    out.push((at, Arg::Word(w.clone())));
                    self.pos += 1;
                }
                Some(Tok::Num(n, rel)) => {
                    out.push((at, Arg::Num { v: *n, rel: *rel }));
                    self.pos += 1;
                }
                _ => return Ok(out),
            }
        }
    }

    fn args(&mut self, verb: &'static Verb, at: usize) -> Result<Vec<Arg>, ScriptError> {
        let raw = self.raw_args()?;
        let name = verb.name;
        // "play sync": a forgotten ";". (`toggle` is an action, too.)
        let listed = |w: &str| match verb.sig {
            Sig::Words(ws) => ws.contains(&w),
            Sig::Switch | Sig::IndexSwitch(_) | Sig::WordSwitch(_) | Sig::Stem => w == "toggle",
            _ => name == "pad" && w == "shift",
        };
        if let Some((p, Arg::Word(w))) = raw.iter().find(|(_, a)| matches!(a, Arg::Word(w) if self::verb(w).is_some() && !listed(w))) {
            return err(*p, format!("Не хватает «;» перед «{w}»"));
        }
        let too_many = |raw: &[(usize, Arg)], n: usize| -> Result<(), ScriptError> {
            match raw.get(n) {
                Some((a, _)) => err(*a, format!("Лишнее у «{name}»")),
                None => Ok(()),
            }
        };
        let switch = |a: Option<&(usize, Arg)>| -> Result<(), ScriptError> {
            match a {
                None => Ok(()),
                Some((_, Arg::Word(w))) if ["on", "off", "toggle"].contains(&w.as_str()) => Ok(()),
                Some((p, _)) => err(*p, format!("У «{name}» можно on, off или toggle")),
            }
        };
        let index = |a: Option<&(usize, Arg)>, max: usize| -> Result<(), ScriptError> {
            match a {
                Some((_, Arg::Num { v, rel: false })) if v.fract() == 0.0 && *v >= 1.0 && *v <= max as f64 => Ok(()),
                Some((p, _)) => err(*p, format!("У «{name}» номер от 1 до {max}")),
                None => err(at, format!("У «{name}» нужен номер от 1 до {max}")),
            }
        };
        match verb.sig {
            Sig::Bare => too_many(&raw, 0)?,
            Sig::Switch => {
                switch(raw.first())?;
                too_many(&raw, 1)?;
            }
            Sig::Level => {
                if let Some((p, a)) = raw.first() {
                    if a.num().is_none() {
                        return err(*p, format!("У «{name}» нужно число"));
                    }
                }
                too_many(&raw, 1)?;
            }
            Sig::Index(max) => {
                index(raw.first(), max)?;
                if name == "pad" {
                    match raw.get(1) {
                        None => {}
                        Some((_, Arg::Word(w))) if w == "shift" => {}
                        Some((p, _)) => return err(*p, "После номера пэда можно только «shift»"),
                    }
                    too_many(&raw, 2)?;
                } else {
                    too_many(&raw, 1)?;
                }
            }
            Sig::IndexSwitch(max) => {
                index(raw.first(), max)?;
                switch(raw.get(1))?;
                too_many(&raw, 2)?;
            }
            Sig::Beats => {
                match raw.first() {
                    None => {}
                    Some((_, Arg::Num { v, rel: false })) if *v > 0.0 && *v <= 512.0 => {}
                    Some((p, _)) => return err(*p, format!("У «{name}» число долей больше нуля: 4, 1/2, 0.25")),
                }
                too_many(&raw, 1)?;
            }
            Sig::Jump => {
                match raw.first() {
                    None => {}
                    Some((_, Arg::Word(w))) if w == "back" || w == "forward" => {}
                    Some((_, Arg::Num { v, .. })) if *v != 0.0 && v.abs() <= 512.0 => {}
                    Some((p, _)) => return err(*p, "Прыжок: число долей со знаком, back или forward"),
                }
                too_many(&raw, 1)?;
            }
            Sig::Size => {
                match raw.first() {
                    Some((_, Arg::Word(w))) if w == "up" || w == "down" => {}
                    Some((_, Arg::Num { v, rel: false })) if *v > 0.0 && *v <= 512.0 => {}
                    Some((p, _)) => return err(*p, format!("У «{name}» можно up, down или число долей")),
                    // An encoder: up or down by how it turns.
                    None => {}
                }
                too_many(&raw, 1)?;
            }
            Sig::Words(words) => {
                match raw.first() {
                    Some((_, Arg::Word(w))) if words.contains(&w.as_str()) => {}
                    Some((p, _)) => return err(*p, format!("У «{name}» можно: {}", words.join(", "))),
                    None => return err(at, format!("У «{name}» нужно одно из: {}", words.join(", "))),
                }
                too_many(&raw, 1)?;
            }
            Sig::Stem => {
                match raw.first() {
                    Some((_, Arg::Word(w))) if STEM_NAMES.contains(&w.as_str()) => {}
                    Some((p, _)) => return err(*p, format!("У «{name}» можно: {}", STEM_NAMES.join(", "))),
                    None => return err(at, format!("У «{name}» нужно одно из: {}", STEM_NAMES.join(", "))),
                }
                match raw.get(1) {
                    None => {}
                    Some((_, Arg::Word(w))) if ["on", "off", "toggle"].contains(&w.as_str()) => {}
                    Some((_, a)) if a.num().is_some() => {}
                    Some((p, _)) => return err(*p, "После стема — on, off, toggle или громкость 0…100"),
                }
                too_many(&raw, 2)?;
            }
            Sig::WordSwitch(words) => {
                match raw.first() {
                    Some((_, Arg::Word(w))) if words.contains(&w.as_str()) => {}
                    Some((p, _)) => return err(*p, format!("У «{name}» можно: {}", words.join(", "))),
                    None => return err(at, format!("У «{name}» нужно одно из: {}", words.join(", "))),
                }
                switch(raw.get(1))?;
                too_many(&raw, 2)?;
            }
            Sig::OptNum => {
                if let Some((p, a)) = raw.first() {
                    if a.num().is_none() {
                        return err(*p, format!("У «{name}» нужно число"));
                    }
                }
                too_many(&raw, 1)?;
            }
            Sig::VarNum | Sig::VarOnly => {
                match raw.first() {
                    Some((p, Arg::Word(w))) if is_reserved(w) => return err(*p, format!("«{w}» — занятое слово")),
                    Some((_, Arg::Word(_))) => {}
                    Some((p, _)) => return err(*p, format!("У «{name}» нужно имя переменной")),
                    None => return err(at, format!("У «{name}» нужно имя переменной")),
                }
                if verb.sig == Sig::VarNum {
                    match raw.get(1) {
                        Some((_, a)) if a.num().is_some() => {}
                        Some((p, _)) => return err(*p, format!("У «{name}» после имени нужно число")),
                        None => return err(at, format!("У «{name}» после имени нужно число")),
                    }
                    if name == "cycle" && raw[1].1.num().is_some_and(|n| n < 1.0 || n.fract() != 0.0) {
                        return err(raw[1].0, "У «cycle» целое число от 1");
                    }
                    too_many(&raw, 2)?;
                } else {
                    too_many(&raw, 1)?;
                }
            }
        }
        Ok(raw.into_iter().map(|(_, a)| a).collect())
    }

    fn cond(&mut self) -> Result<Cond, ScriptError> {
        let mut list = vec![self.conj()?];
        while self.is_word("or") {
            self.pos += 1;
            list.push(self.conj()?);
        }
        Ok(if list.len() == 1 { list.pop().unwrap() } else { Cond::Or(list) })
    }

    fn conj(&mut self) -> Result<Cond, ScriptError> {
        let mut list = vec![self.neg()?];
        while self.is_word("and") {
            self.pos += 1;
            list.push(self.neg()?);
        }
        Ok(if list.len() == 1 { list.pop().unwrap() } else { Cond::And(list) })
    }

    fn neg(&mut self) -> Result<Cond, ScriptError> {
        self.nested(Self::one_cond)
    }

    fn one_cond(&mut self) -> Result<Cond, ScriptError> {
        if self.is_word("not") {
            self.pos += 1;
            return Ok(Cond::Not(Box::new(self.neg()?)));
        }
        if self.peek() == Some(&Tok::Open) {
            self.pos += 1;
            let c = self.cond()?;
            if self.next() != Some(Tok::Close) {
                return err(self.at(), "Не хватает «)»");
            }
            return Ok(c);
        }
        let deck = self.deck();
        let at = self.at();
        let name = match self.next() {
            Some(Tok::Word(w)) if !KEYWORDS.contains(&w.as_str()) => w,
            Some(t) => return err(at, format!("Ожидалось условие, а не {t}")),
            None => return err(at, "Ожидалось условие"),
        };
        let query = match query(&name) {
            Some(q) => Query::Builtin(q),
            None if verb(&name).is_some() => return err(at, format!("«{name}» — действие, а не условие")),
            None => Query::Var(name),
        };
        let mut arg = None;
        if let (Query::Builtin(q), Some(Tok::Num(n, _))) = (&query, self.peek()) {
            if q.takes {
                arg = Some(*n);
                self.pos += 1;
            }
        }
        if let Query::Builtin(q) = &query {
            if q.takes && arg.is_none() && q.name != "held" {
                return err(at, format!("У «{}» нужен номер", q.name));
            }
        }
        let cmp = match self.peek() {
            Some(Tok::Cmp(c)) => {
                let c = *c;
                self.pos += 1;
                match self.next() {
                    Some(Tok::Num(n, _)) => Some((c, n)),
                    _ => return err(self.at(), "После сравнения нужно число"),
                }
            }
            _ => None,
        };
        Ok(Cond::Test { deck, query, arg, cmp })
    }
}

fn is_reserved(w: &str) -> bool {
    KEYWORDS.contains(&w) || matches!(w, "A" | "B" | "C" | "D" | "other") || query(w).is_some() || verb(w).is_some()
}

/// Read a script.
pub fn parse(src: &str) -> Result<Stmt, ScriptError> {
    let toks = lex(src)?;
    if toks.is_empty() {
        return err(0, "Пустой скрипт");
    }
    let end = src.chars().count();
    let mut p = Parser { toks, pos: 0, end, depth: 0 };
    let s = p.seq()?;
    match p.peek() {
        None => Ok(s),
        Some(Tok::Close) => err(p.at(), "Лишняя «)»"),
        Some(Tok::Word(w)) if w == "else" => err(p.at(), "«else» без «if … then»"),
        Some(t) => err(p.at(), format!("Ожидалось «;» перед {t}")),
    }
}

impl Stmt {
    /// The script calls this action somewhere.
    pub fn calls(&self, name: &str) -> bool {
        match self {
            Stmt::Call(c) => c.verb.name == name,
            Stmt::Seq(l) => l.iter().any(|s| s.calls(name)),
            Stmt::If { then, other, .. } => then.calls(name) || other.as_ref().is_some_and(|o| o.calls(name)),
        }
    }

    /// Some condition inside asks `held`.
    pub fn uses_held(&self) -> bool {
        match self {
            Stmt::Call(_) => false,
            Stmt::Seq(l) => l.iter().any(Stmt::uses_held),
            Stmt::If { cond, then, other } => cond.uses_held() || then.uses_held() || other.as_ref().is_some_and(|o| o.uses_held()),
        }
    }
}

impl Cond {
    pub fn uses_held(&self) -> bool {
        match self {
            Cond::Or(l) | Cond::And(l) => l.iter().any(Cond::uses_held),
            Cond::Not(c) => c.uses_held(),
            Cond::Test { query: Query::Builtin(q), .. } => q.name == "held",
            Cond::Test { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readme_examples() {
        // The examples in README.md must keep working.
        let readme = include_str!("../../../README.md");
        let block = readme.split("## Язык действий").nth(1).and_then(|r| r.split("```").nth(1)).expect("examples block");
        let mut n = 0;
        for line in block.lines().filter(|l| !l.trim().is_empty()) {
            let script = line.split("   ").next().unwrap().trim();
            if let Err(e) = parse(script) {
                panic!("README: «{script}»: {} (at {})", e.message, e.at);
            }
            n += 1;
        }
        assert!(n >= 8);
    }

    fn call(s: &Stmt) -> &Call {
        match s {
            Stmt::Call(c) => c,
            other => panic!("not a call: {other:?}"),
        }
    }

    #[test]
    fn simple_actions_decks_and_numbers() {
        let s = parse("play").unwrap();
        assert_eq!((call(&s).verb.name, call(&s).deck), ("play", DeckRef::This));
        let s = parse("B cue").unwrap();
        assert_eq!(call(&s).deck, DeckRef::Fixed(1));
        let s = parse("other sync on").unwrap();
        assert_eq!((call(&s).deck, call(&s).args.clone()), (DeckRef::Other, vec![Arg::Word("on".into())]));
        assert_eq!(call(&parse("loop 1/4").unwrap()).args, [Arg::Num { v: 0.25, rel: false }]);
        assert_eq!(call(&parse("volume +5%").unwrap()).args, [Arg::Num { v: 5.0, rel: true }]);
        assert_eq!(call(&parse("crossfader to -50").unwrap()).args, [Arg::To(-50.0)]);
        assert_eq!(call(&parse("jump -4").unwrap()).args, [Arg::Num { v: -4.0, rel: true }]);
        assert_eq!(call(&parse("pad 3 shift").unwrap()).args, [Arg::Num { v: 3.0, rel: false }, Arg::Word("shift".into())]);
        assert!(matches!(parse("play; sync;").unwrap(), Stmt::Seq(l) if l.len() == 2));
    }

    #[test]
    fn conditions() {
        let s = parse("if shift then hotcue_delete 1 else hotcue 1").unwrap();
        let Stmt::If { cond, then, other } = s else { panic!() };
        assert!(matches!(cond, Cond::Test { query: Query::Builtin(q), .. } if q.name == "shift"));
        assert_eq!(call(&then).verb.name, "hotcue_delete");
        assert_eq!(call(other.as_ref().unwrap()).verb.name, "hotcue");

        let s = parse("if A playing and not (B playing or B loaded) then B sync").unwrap();
        let Stmt::If { cond: Cond::And(parts), .. } = s else { panic!() };
        assert!(matches!(&parts[0], Cond::Test { deck: DeckRef::Fixed(0), .. }));
        assert!(matches!(&parts[1], Cond::Not(c) if matches!(**c, Cond::Or(_))));

        let s = parse("if held 1s then loop_exit else loop").unwrap();
        assert!(s.uses_held());
        let Stmt::If { cond: Cond::Test { arg, .. }, .. } = s else { panic!() };
        assert_eq!(arg, Some(1.0));
        let s = parse("if held 300ms then nothing").unwrap();
        let Stmt::If { cond: Cond::Test { arg, .. }, .. } = s else { panic!() };
        assert_eq!(arg, Some(0.3));

        let s = parse("if mode == 2 then (pause; jump back) else play").unwrap();
        let Stmt::If { cond: Cond::Test { query, cmp, .. }, then, .. } = s else { panic!() };
        assert_eq!(query, Query::Var("mode".into()));
        assert_eq!(cmp, Some((Cmp::Eq, 2.0)));
        assert!(matches!(*then, Stmt::Seq(_)));
        // `else` goes with the nearest `if`.
        let s = parse("if shift then if playing then pause else play").unwrap();
        let Stmt::If { other, then, .. } = s else { panic!() };
        assert!(other.is_none());
        assert!(matches!(*then, Stmt::If { other: Some(_), .. }));
    }

    #[test]
    fn mistakes_are_explained() {
        let e = |s: &str| parse(s).unwrap_err();
        assert_eq!(e("").message, "Пустой скрипт");
        assert!(e("plya").message.contains("Нет такого действия «plya»"));
        assert_eq!(e("plya").at, 0);
        assert!(e("hotcue 9").message.contains("от 1 до 8"));
        assert_eq!(e("A hotcue 9").at, 9);
        assert!(e("hotcue").message.contains("нужен номер"));
        assert!(e("sync maybe").message.contains("on, off или toggle"));
        assert!(e("if playing pause").message.contains("«then»"));
        assert!(e("(play; sync").message.contains("«)»"));
        assert!(e("play)").message.contains("Лишняя"));
        assert_eq!(e("play sync").message, "Не хватает «;» перед «sync»");
        assert!(parse("pad_page loop").is_ok(), "a page named like an action");
        assert!(parse("pad_page scratch; pad_page scratch_bank").is_ok());
        assert!(parse("scratch 1; no_reverse on").is_ok());
        assert!(parse("other scratch_bank 2").is_ok());
        assert!(e("scratch").message.contains("нужен номер"));
        assert!(e("scratch 9").message.contains("от 1 до 8"));
        assert!(e("scratch_stop 1").message.contains("Лишнее"));
        assert!(e("scratch_over maybe").message.contains("on, off или toggle"));
        assert!(e("if clone then play").message.contains("действие, а не условие"));
        assert!(e("volume 5 kg").message.contains("Лишнее"));
        assert!(e("volume 5kg").message.contains("единица"));
        assert!(e("loop 1/0").message.contains("ноль"));
        assert!(e("loop -2").message.contains("больше нуля"));
        assert!(e("if play then pause").message.contains("действие, а не условие"));
        assert!(e("set playing 1").message.contains("занятое"));
        assert!(e("cycle x 0").message.contains("от 1"));
        assert!(e("play else pause").message.contains("без «if"));
        assert!(e("play & sync").message.contains("Лишний символ"));
        assert!(e("pad_page sideways").message.contains("next"));
        assert!(parse("layout live").is_ok());
        assert_eq!(e("layout foo").message, "У «layout» можно: simple, normal, live, next");
        assert!(e("layout").message.contains("нужно одно из"));
    }

    #[test]
    fn every_switch_takes_its_three_words() {
        for v in VERBS {
            let before = match v.sig {
                Sig::Switch => String::new(),
                Sig::IndexSwitch(_) => "1 ".into(),
                Sig::WordSwitch(words) => format!("{} ", words[0]),
                Sig::Stem => format!("{} ", STEM_NAMES[0]),
                _ => continue,
            };
            for word in ["on", "off", "toggle"] {
                let src = format!("{} {before}{word}", v.name);
                let s = parse(&src).unwrap_or_else(|e| panic!("{src}: {e}"));
                assert_eq!(call(&s).args.last(), Some(&Arg::Word(word.into())), "{src}");
            }
        }
        // It is still an action of its own.
        assert!(matches!(parse("link_tracks toggle; toggle x").unwrap(), Stmt::Seq(l) if l.len() == 2));
        assert_eq!(parse("pause toggle x").unwrap_err().message, "Не хватает «;» перед «toggle»");
    }

    /// A script from a file or the network must not bring the app down.
    #[test]
    fn a_script_is_only_so_deep() {
        let deep = |open: &str, inside: &str, close: &str, n: usize| parse(&format!("{}{inside}{}", open.repeat(n), close.repeat(n)));
        let too_deep = |r: Result<Stmt, ScriptError>| assert!(r.unwrap_err().message.contains("вложенных"));
        for n in [MAX_DEPTH, 200_000] {
            too_deep(deep("(", "play", ")", n));
            too_deep(deep("if shift then ", "play", "", n));
            too_deep(deep("if shift then play else ", "play", "", n));
            too_deep(parse(&format!("if {}shift then play", "not ".repeat(n))));
            too_deep(parse(&format!("if {}shift{} then play", "(".repeat(n), ")".repeat(n))));
        }
        assert!(deep("(", "play", ")", 30).is_ok());
        assert!(deep("if shift then play else ", "play", "", 30).is_ok());
        // One after another is not deep.
        assert!(parse(&"(play); if not shift then sync; ".repeat(500)).is_ok());
    }

    #[test]
    fn every_verb_has_help_and_a_unique_name() {
        let mut names: Vec<_> = VERBS.iter().map(|v| v.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), VERBS.len());
        assert!(VERBS.iter().all(|v| !v.help.is_empty()));
        for v in VERBS.iter().filter(|v| v.sig == Sig::Level) {
            assert!(v.range.0 < v.range.1, "{}", v.name);
        }
        for v in VERBS.iter().filter(|v| v.group == SCRATCH) {
            let src = if v.sig == Sig::Index(8) { format!("B {} 8", v.name) } else { v.name.to_string() };
            assert_eq!(call(&parse(&src).unwrap()).verb.name, v.name);
        }
        assert_eq!(VERBS.iter().filter(|v| v.group == SCRATCH).count(), 11);
        // Queries and verbs that share a name mean the same thing.
        assert!(query("hotcue").is_some() && verb("hotcue").is_some());
    }
}
