# DJ Mode

Программа для диджеинга под **macOS** и **Windows**: две деки, микшер, синхронизация по BPM,
хот-кью, лупы, цветные волны, браузер музыки. Открытый исходный код.

> Проект в активной разработке. План — в [ROADMAP.md](ROADMAP.md).

## Стек

| Часть | Технология | Зачем |
|---|---|---|
| Оболочка приложения | [Tauri 2](https://tauri.app) | Нативное окно на Mac и Windows, маленький установщик |
| Аудиодвижок | Rust + [cpal](https://github.com/RustAudio/cpal) | Звук в реальном времени без сборщика мусора: CoreAudio (Mac), WASAPI/ASIO (Windows) |
| Декодирование | [Symphonia](https://github.com/pdeljanov/Symphonia) | MP3, AAC/M4A, FLAC, WAV, AIFF, OGG, ALAC на чистом Rust |
| Анализ | [RustFFT](https://github.com/ejmahler/RustFFT) | BPM, сетка битов, тональность, цветная волна |
| Теги | [Lofty](https://github.com/Serial-ATA/lofty-rs) | Название, артист, BPM, обложка |
| Интерфейс | React + TypeScript + Vite | Волны и джоги на Canvas, 60 кадров в секунду |

Структура:

```
crates/dj-engine/   аудиодвижок: деки, микшер, DSP, декодер, анализ (без привязки к UI, с тестами)
src-tauri/          приложение Tauri: команды, события, браузер файлов
src/                интерфейс на React
```

## Запуск для разработки

Нужны [Rust](https://rustup.rs) (stable) и [Node.js](https://nodejs.org) 20+.
На Windows — ещё Microsoft C++ Build Tools и WebView2 (в Windows 10/11 уже есть).

```bash
npm install
npm run tauri dev
```

Сборка установщика (`.dmg` / `.msi`):

```bash
npm run tauri build
```

Тесты движка:

```bash
cargo test -p dj-engine
```

## Лицензия

Двойная лицензия на выбор: [MIT](LICENSE-MIT) или [Apache 2.0](LICENSE-APACHE).
