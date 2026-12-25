//! DJ Mode audio engine.
//!
//! The engine owns the real-time audio thread: decks, the mixer, the
//! headphone cue bus and the master limiter. Everything outside the audio
//! callback talks to it through a lock-free command queue ([`Engine::send`])
//! and reads its state back through atomics ([`Engine::snapshot`]).
//!
//! Decoding ([`decode`]), tag reading ([`meta`]) and analysis ([`analysis`])
//! are plain functions meant to run on worker threads.

// Stereo audio is processed as interleaved pairs; `chunks_exact(2)` reads
// more plainly here than `as_chunks::<2>()`.
#![allow(clippy::chunks_exact_to_as_chunks)]

pub mod analysis;
pub mod announce;
pub mod color;
pub mod command;
mod core;
mod deck;
pub mod decode;
pub mod dsp;
pub mod edit;
pub mod encode;
mod engine;
pub mod fx;
mod input;
mod keylock;
pub mod meta;
mod metronome;
pub mod nn;
pub mod poscode;
pub mod resample;
pub mod sampler;
pub mod scratch;
pub mod serato;
pub mod sounds;
pub mod stems;
pub mod spill;
mod status;
pub mod stretch;
pub mod stream;
pub mod timecode;
pub mod track;
pub mod vocal;
pub mod zipped;

pub use announce::{AnnounceCmd, Over};
pub use command::{Censor, Command, CrossfaderCurve, CuePoint, CueSet, DeckCmd, MixerCmd, Routing, XfAssign};
pub use engine::{AudioConfig, DeviceInfo, Engine, EngineError, RecordTap, StreamInfo};
pub use input::{record_input, LiveInput};
pub use timecode::{input_devices, Record, TimecodeConfig, TimecodeDeck, TimecodeInfo, TimecodeInput, TimecodeMode};
pub use color::ColorFx;
pub use stream::{AacFrames, CastEncoder, CastFormat};
pub use fx::{FxKind, FX_SLOTS};
pub use sampler::{Follow, PadSettings, SampleMode, SamplerCmd, Trigger, SAMPLER_PADS};
pub use scratch::ScratchRun;
pub use status::{AnnounceSnapshot, DeckSnapshot, EngineSnapshot, LoopSnapshot, SamplerSnapshot, SandboxSnapshot, SavedLoop, ScratchSnapshot};
pub use track::{Beatgrid, Pin, Track};

/// Number of decks the engine mixes. The UI currently shows two.
pub const MAX_DECKS: usize = 4;
/// Hot cue slots per deck.
pub const HOT_CUES: usize = 8;
/// Saved loop slots per deck.
pub const SAVED_LOOPS: usize = 8;
/// Slices the slicer divides a stretch of the track into.
pub const SLICES: usize = 8;
