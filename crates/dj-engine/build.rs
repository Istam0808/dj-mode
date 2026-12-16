// Compiles the vendored Signalsmith Stretch (header-only C++) behind a small
// C interface. Needs only a C++14 compiler: Clang on macOS, MSVC on Windows.

fn main() {
    println!("cargo:rerun-if-changed=cpp/stretch.cpp");
    println!("cargo:rerun-if-changed=vendor/signalsmith-stretch/signalsmith-stretch.h");
    println!("cargo:rerun-if-changed=vendor/signalsmith-linear/fft.h");
    println!("cargo:rerun-if-changed=vendor/signalsmith-linear/stft.h");

    cc::Build::new()
        .cpp(true)
        .std("c++14")
        .file("cpp/stretch.cpp")
        .include("vendor")
        // Third-party code: its warnings are not ours to fix.
        .warnings(false)
        .compile("djstretch");
}
