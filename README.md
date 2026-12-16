# DJ Mode

Программа для диджеинга под **macOS** и **Windows**: две деки, микшер, синхронизация по BPM,
Key Lock и сдвиг тональности, Slip, хот-кью и сохранённые лупы (запоминаются для каждого трека),
страницы пэдов (луп-ролл, лупы, прыжки, слайсер, кью-лупы, Keycue), редактор сетки с TAP и метрономом,
эффекты деки в такт (эхо, реверб, фланжер, фейзер, гейт по рисункам, пинг-понг, вау, панорама, крашер,
торможение, бэкспин, остановка ленты) с пресетами, Color FX на ручке фильтра и Mix FX на кроссфейдере
(фильтр, эхо, реверб, шум, крашер, «самолёт», луп-ролл, тональность), мастер-эффекты, сэмплер с банками
(в том числе на трек), выходом через деку, записью с деки, мастера и микрофона и обрезкой; запись микса
в FLAC/WAV/OGG/AAC (и MP3 на Windows) с треклистом (.cue), микрофоном и файлом на каждый трек;
цветные волны. Библиотека на SQLite: пакетный анализ, плейлисты, Sidelist, история, умные папки
и быстрые фильтры, редактор тегов и точек трека, Automix (сведение по долям, кроссфейд, подряд)
с редактором переходов, импорт из iTunes, Rekordbox, Traktor и Serato. Свой язык действий для клавиш,
пэдов и MIDI-контроллеров (условия, Shift, удержание) с редактором клавиатуры, Learn для MIDI,
мягким перехватом фейдеров и подсветкой кнопок. MIDI Clock в фазе ведущей деки и управление по OSC
с планшета или из другой программы. Режим внешнего микшера: каждая дека — на свою пару выходов.
Открытый исходный код.

> Проект в активной разработке. План — в [ROADMAP.md](ROADMAP.md).

## Стек

| Часть | Технология | Зачем |
|---|---|---|
| Оболочка приложения | [Tauri 2](https://tauri.app) | Нативное окно на Mac и Windows, маленький установщик |
| Аудиодвижок | Rust + [cpal](https://github.com/RustAudio/cpal) | Звук в реальном времени без сборщика мусора: CoreAudio (Mac), WASAPI/ASIO (Windows) |
| Декодирование | [Symphonia](https://github.com/pdeljanov/Symphonia) | MP3, AAC/M4A, FLAC, WAV, AIFF, OGG, ALAC на чистом Rust |
| Анализ | [RustFFT](https://github.com/ejmahler/RustFFT) | BPM, сетка битов, тональность, цветная волна |
| Key Lock | [Signalsmith Stretch](https://github.com/Signalsmith-Audio/signalsmith-stretch) (C++, MIT) | Темп без смены тональности и тональность без смены темпа; исходники в `crates/dj-engine/vendor` |
| Теги | [Lofty](https://github.com/Serial-ATA/lofty-rs) | Название, артист, BPM, обложка |
| Библиотека | [SQLite](https://sqlite.org) через [rusqlite](https://github.com/rusqlite/rusqlite) | Треки, папки, плейлисты и история в одном файле `library.db`; каждое изменение — маленькая запись, а не перезапись всей библиотеки |
| Контроллеры | [midir](https://github.com/Boddlnagg/midir) | MIDI: CoreMIDI на Mac, WinMM на Windows; устройства подключаются на ходу. Он же отправляет MIDI Clock |
| OSC | [rosc](https://github.com/klingtnet/rosc) | Управление по сети (UDP) и ответ с состоянием |
| Импорт | [plist](https://github.com/ebarnard/rust-plist), [quick-xml](https://github.com/tafia/quick-xml) | Библиотеки iTunes, Rekordbox и Traktor; крейты Serato читаются своим кодом |
| Запись микса | Свой кодер FLAC и WAV; OGG через libvorbis (BSD); AAC и MP3 — кодерами системы | Без потерь — без внешних библиотек, проверяется через Symphonia бит в бит. AAC: AudioToolbox на Mac, Media Foundation на Windows; MP3: только Windows (у LAME лицензия LGPL) |
| Интерфейс | React + TypeScript + Vite | Волны и джоги на Canvas, 60 кадров в секунду |

Структура:

```
crates/dj-engine/   аудиодвижок: деки, микшер, DSP, декодер, анализ (без привязки к UI, с тестами)
crates/sys-encode/  кодеры системы для записи: AAC (Mac, Windows), MP3 (Windows)
src-tauri/          приложение Tauri: команды, события, браузер файлов, библиотека,
                    язык действий для клавиш и контроллеров (src-tauri/src/control)
src/                интерфейс на React
```

## Язык действий

Клавиши, пэды «СВОИ» и MIDI-контроллеры (кнопка «MIDI» вверху: «Выучить» — и тронуть ручку
на контроллере) выполняют короткие скрипты. Список всех действий
и условий — в окне «Клавиатура» (кнопка «?»), по ссылке «Справка».

```
play                                  play / пауза на своей деке
B sync; other play                    синхронизировать деку B, запустить другую деку
if shift then hotcue_delete 1 else hotcue 1
if looping then loop_exit else loop 4
volume +5                             со знаком — относительно, в процентах
crossfader to -100                    to — точное значение (−100…100)
loop 1/4                              лупы и прыжки — в долях
if held 500ms then stop else cue      решается, когда кнопку отпустили
toggle my_mode; if my_mode then pad_page roll else pad_page cues
```

Дека пишется в начале: `A`, `B` или `other`; без неё действие идёт на деку клавиши или пэда.

## MIDI Clock и OSC

Вкладка «MIDI Clock и OSC» в окне «MIDI».

**MIDI Clock** — 24 импульса на долю ведущей деки (авто — та, что звучит, или A / B), в фазе с её
сеткой: внешняя драм-машина или Ableton Live идут вместе с треком. На Mac есть виртуальный порт
«DJ Mode Clock», на Windows — любой MIDI-выход (для программ на том же компьютере подойдёт loopMIDI).
Start приходит на ближайшую тактовую черту деки; можно включить Start и Stop вместе с декой, а скрипт
`clock start` / `clock stop` повесить на кнопку. Задержка (мс) подстраивает клок под задержку звука.

**OSC** — выключен по умолчанию; включённым программой может управлять любое устройство в сети
(можно ограничить этим компьютером). Адреса — те же действия языка:

```
/dj/a/play                   кнопка (1 — нажата, 0 — отпущена; без числа — нажатие)
/dj/a/pfl/set 1              переключатель для toggle-кнопки: 1 — включить, 0 — выключить
/dj/b/volume 0.8             фейдер, 0…1
/dj/mix/crossfader 0.5       весь микс
/dj/a/hotcue/3               слова после действия — его аргументы
/dj/a/jog -2                 энкодеры (browse, jog, loop_size) — шагами
/dj/run "A sync; B play"     любой скрипт
```

Обратно (на заданный адрес или тому, кто прислал) приходит состояние тех же адресов — 1/0 для кнопок,
0…1 для фейдеров — и `/dj/a/title`, `artist`, `bpm`, `elapsed`, `remaining`, `progress`, `playing`:
только изменения, до 20 раз в секунду, и всё целиком раз в 5 секунд.

## Запуск для разработки

Нужны [Rust](https://rustup.rs) (stable), [Node.js](https://nodejs.org) 20+ и компилятор C++:
на Mac — Xcode Command Line Tools (`xcode-select --install`), на Windows — Microsoft C++ Build Tools
(они же нужны самому Rust) и WebView2 (в Windows 10/11 уже есть).

```bash
npm install
npm run tauri dev
```

Сборка установщика (`.dmg` / `.msi`):

```bash
npm run tauri build
```

Тесты движка и интерфейса:

```bash
cargo test -p dj-engine
npm test
```

## Лицензия

Двойная лицензия на выбор: [MIT](LICENSE-MIT) или [Apache 2.0](LICENSE-APACHE).

Сторонний код в `crates/dj-engine/vendor/` (Signalsmith Stretch и Signalsmith Linear) распространяется
по лицензии MIT, тексты лицензий лежат рядом с исходниками. Для записи в OGG собираются libvorbis и
libogg (BSD-3-Clause) — их уведомления в [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
