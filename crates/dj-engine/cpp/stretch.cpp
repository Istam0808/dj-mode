// C interface to Signalsmith Stretch for the Rust engine (src/stretch.rs).
// Audio is interleaved; every call is real-time safe except create/destroy.

#include "signalsmith-stretch/signalsmith-stretch.h"

namespace {

// Channel-major view of an interleaved buffer, as Signalsmith expects.
template <class T>
struct Interleaved {
    T *data;
    int channels;

    struct Channel {
        T *data;
        int channel;
        int stride;
        T &operator[](int i) const { return data[i * stride + channel]; }
    };

    Channel operator[](int c) const { return Channel{data, c, channels}; }
};

struct Handle {
    signalsmith::stretch::SignalsmithStretch<float> stretch;
    int channels;
    // Fixed seed: identical input gives identical output (tests, renders).
    Handle() : stretch(1) {}
};

} // namespace

extern "C" {

void *djs_create(int channels, float sample_rate) {
    auto *h = new Handle();
    h->channels = channels;
    h->stretch.presetDefault(channels, sample_rate);
    return h;
}

void djs_destroy(void *h) { delete static_cast<Handle *>(h); }

void djs_reset(void *h) { static_cast<Handle *>(h)->stretch.reset(); }

int djs_input_latency(void *h) { return static_cast<Handle *>(h)->stretch.inputLatency(); }

int djs_output_latency(void *h) { return static_cast<Handle *>(h)->stretch.outputLatency(); }

int djs_block_samples(void *h) { return static_cast<Handle *>(h)->stretch.blockSamples(); }

int djs_interval_samples(void *h) { return static_cast<Handle *>(h)->stretch.intervalSamples(); }

void djs_set_transpose(void *h, float factor) {
    static_cast<Handle *>(h)->stretch.setTransposeFactor(factor);
}

void djs_seek(void *p, const float *input, int frames, double rate) {
    auto *h = static_cast<Handle *>(p);
    Interleaved<const float> in{input, h->channels};
    h->stretch.seek(in, frames, rate);
}

void djs_process(void *p, const float *input, int in_frames, float *output, int out_frames) {
    auto *h = static_cast<Handle *>(p);
    Interleaved<const float> in{input, h->channels};
    Interleaved<float> out{output, h->channels};
    h->stretch.process(in, in_frames, out, out_frames);
}

} // extern "C"
