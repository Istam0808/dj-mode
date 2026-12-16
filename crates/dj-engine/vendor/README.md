# Vendored third-party code

| Folder | Project | Version | License |
|---|---|---|---|
| `signalsmith-stretch/` | [Signalsmith Stretch](https://github.com/Signalsmith-Audio/signalsmith-stretch) — time-stretch and pitch-shift | 1.3.1 | MIT (`LICENSE.txt`) |
| `signalsmith-linear/` | [Signalsmith Linear](https://github.com/Signalsmith-Audio/linear) — FFT / STFT used by Stretch (`fft.h`, `stft.h` only) | as shipped with Stretch 1.3.1 | MIT (`LICENSE.txt`) |

The headers are unmodified. They are compiled by `build.rs` together with
`cpp/stretch.cpp`, a small C interface used from `src/stretch.rs`. Only a C++14
compiler is needed (Clang on macOS, MSVC on Windows); no libclang or CMake.
