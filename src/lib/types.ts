// Mirrors of the Rust types sent over IPC (serde camelCase).
import type { FxKind } from "./fx";
import type { Layout } from "./look";

export interface LoopSnapshot {
  start: number;
  end: number;
  active: boolean;
}

export interface DeckSnapshot {
  /** Level in the master: fader × crossfader, 0 … 1. */
  outGain: number;
  trackId: number;
  loaded: boolean;
  duration: number;
  position: number;
  playing: boolean;
  tempo: number;
  rate: number;
  sync: boolean;
  quantize: boolean;
  keyLock: boolean;
  /** Pitch shift in semitones. */
  keyShift: number;
  slip: boolean;
  /** Where the track carries on when the slip action or loop roll ends. */
  slipPosition: number | null;
  metronome: boolean;
  /** Which FX slots are on. */
  fxOn: boolean[];
  /** Size of the loop roll being held, in beats. */
  roll: number | null;
  /** Slicer pad being held. */
  slice: number | null;
  cue: number;
  hotCues: (number | null)[];
  savedLoops: ({ start: number; end: number } | null)[];
  loop: LoopSnapshot | null;
  /** On a floating grid: its tempo where the playhead is, and the constant
   *  grid that matches there. */
  bpm: number | null;
  firstBeat: number;
  pfl: boolean;
  peak: [number, number];
  /** Timecode vinyl in use: the record's speed (1 = normal). */
  timecode: number | null;
  timecodeLevel: number;
  /** Where on the record the needle is, seconds from its beginning; null
   * until the place has been read. `timecodeLocked`: it is being read now. */
  timecodePos: number | null;
  timecodeLocked: boolean;
  timecodeMode: TimecodeMode;
  /** The track's stems are ready. */
  stems: boolean;
  /** Stem levels 0 … 1: vocal, melody, bass, kick, hi-hat. */
  stemGains: number[];
  /** Silent while the record moves backwards. */
  noReverse: boolean;
  /** Back in phase after a scratch by hand and a change of tempo. */
  beatHold: boolean;
  /** A scratch pattern running over the track; position and rate above stay
   * the track's own. `beat` null: waiting for the beat to start on. */
  scratch: { id: number; beat: number | null; position: number; rate: number; over: boolean } | null;
}

/** How the record moves within a stroke. */
export type StrokeCurve = "smooth" | "even" | "early" | "late";

export interface Stroke {
  /** How long it takes, beats. */
  beats: number;
  /** How far the record goes, in beats of record; back is negative, 0 is held still. */
  travel: number;
  curve: StrokeCurve;
}

export interface ScratchPattern {
  id: string;
  name: string;
  strokes: Stroke[];
  /** Where the fader is shut, in beats of the pattern: [from, to]. */
  closed: [number, number][];
  builtIn: boolean;
}

export interface ScratchView {
  patterns: ScratchPattern[];
  /** The pattern on each pad of the page SCRATCH, by id. */
  pads: string[];
  /** The track is heard under the scratch. */
  over: boolean;
  /** Scratches start on the beat. */
  quantize: boolean;
}

/** Where a file of a scratch bank starts from. */
export type LoadPoint = { kind: "start" } | { kind: "cue" } | { kind: "hot"; index: number } | { kind: "time"; secs: number };

export interface BankPad {
  path: string;
  name: string;
  color: string | null;
  at: LoadPoint;
}

export interface ScratchBank {
  name: string;
  pads: (BankPad | null)[];
}

export interface ScratchBanks {
  active: number;
  banks: ScratchBank[];
  /** Per deck: the pad ([bank, pad]) whose file is on it, and the title of the track put aside for it. */
  decks: { pad: [number, number] | null; back: string | null }[];
}

/** When tracks are split into stems. */
export type StemsMode = "load" | "demand" | "off";
/** "refining": the parts are ready and heard, the network is still at the voice. */
export type StemsState = "working" | "ready" | "refining" | "long" | "none";
export interface StemsEvent {
  deck: number;
  trackId: number;
  state: StemsState;
  /** 0 … 1; while refining, of the better voice. */
  progress: number;
  /** The voice on the deck is the network's. */
  neural: boolean;
}
export interface StemsInfo {
  mode: StemsMode;
  decks: StemsState[];
}

/** An optional model, there once the DJ has downloaded it: "vocal" finds the
 * voice for the stems. */
export type NeuralId = "vocal";
export type NeuralPhase = "absent" | "downloading" | "checking" | "ready" | "error";
export interface NeuralModel {
  id: NeuralId;
  name: string;
  licence: string;
  /** Where its files come from. */
  page: string;
  /** Bytes, all its files together; `done`: of them here so far. */
  size: number;
  phase: NeuralPhase;
  done: number;
  message: string | null;
}
export interface NeuralSettings {
  /** The network's voice on the decks. */
  vocal: boolean;
  /** Most the voices kept on disk may take. */
  cacheGb: number;
}
export interface NeuralStatus {
  settings: NeuralSettings;
  models: NeuralModel[];
  /** Taken by the voices kept on disk. */
  cacheBytes: number;
  /** Voices being made ahead, for the tracks picked in the library. */
  prepare: { done: number; total: number; title: string } | null;
}

/** How the picture is mixed and what fills it. */
export interface VideoSettings {
  /** "audio": the picture follows what is heard; "manual": its own fader. */
  mix: "audio" | "manual";
  transition: string;
  fx: string[];
  /** For tracks without a picture. */
  source: "cover" | "visuals" | "slides" | "camera" | "black";
  /** The camera's name; "": the system's own choice. */
  camera: string;
  visual: string;
  /** Karaoke: lyrics and CD+G graphics on screen. */
  lyrics: boolean;
  /** Artist and title when a track takes over. */
  titles: boolean;
  /** The next karaoke singers, between songs. */
  singers: boolean;
  /** Texts, pictures and clips put over a track in the video editor. */
  overlays: boolean;
  slides: SlideSettings;
}

/** Pictures of a folder, one after another. */
export interface SlideSettings {
  folder: string | null;
  /** How long each stays, in `unit`. */
  every: number;
  unit: "secs" | "bars";
  /** Seconds one takes to come over the other. */
  fade: number;
  shuffle: boolean;
}

/** Recording the picture; used at the next start. */
export interface VideoOutSettings {
  /** The picture's height. */
  size: 720 | 1080;
  /** Mix the microphone in. */
  microphone: boolean;
}

/** What the window is to compress and send while `session` lasts. */
export interface VideoCapture {
  session: number;
  width: number;
  height: number;
  fps: number;
  kbps: number;
}

/** The event "video-out": at every change, and 4 times a second while it runs. */
export interface VideoOutStatus {
  /** Null: nobody needs the picture. */
  capture: VideoCapture | null;
  file: { name: string; folder: string; secs: number; bytes: number } | null;
  /** Pictures a second that come. */
  fps: number;
  /** Something is amiss, in words. */
  note: string | null;
}

/** The event "video-out-ended". */
export interface VideoOutEnded {
  sink: "file" | "live";
  file: string;
  folder: string;
  secs: number;
  bytes: number;
  error: string | null;
}

/** The slide on the screen now. */
export interface SlideView {
  /** Over films too (by hand, by a script or by the schedule). */
  on: boolean;
  path: string | null;
  /** The one after it, to be opened ahead. */
  next: string | null;
  /** Pictures in the folder. */
  count: number;
  /** Why there are none. */
  problem: string | null;
}

/** What a deck's file offers besides its sound. */
export interface DeckMedia {
  trackId: number;
  path: string;
  title: string;
  artist: string;
  video: boolean;
  cdg: string | null;
  lyrics: string | null;
  cover: boolean;
  /** Who sings it, when karaoke put it on the deck. */
  singer: string | null;
}

export interface VideoView {
  settings: VideoSettings;
  open: boolean;
  /** The singer's screen is open. */
  singer: boolean;
  manual: number;
  media: DeckMedia[];
  transitions: string[];
  effects: string[];
  visuals: string[];
  /** Words the event scheduler shows on the screen. */
  message?: string | null;
  slide: SlideView;
  /** By deck. */
  overlays: DeckOverlays[];
}

/** How an overlay comes in; "type" is for texts only. */
export type OverlayAnim = "none" | "rise" | "slide" | "zoom" | "type";
export type OverlayFont = "sans" | "serif" | "display" | "mono";
/** What a clip shorter than its place does: over again, stand still, or play slower. */
export type OverlayFill = "loop" | "hold" | "stretch";

interface OverlayBase {
  /** Seconds of the track. */
  start: number;
  end: number;
  /** The centre, 0…1 of a 16:9 frame inscribed in the screen. */
  x: number;
  y: number;
  /** A text: its letters by the frame's height; a picture or a clip: its width by the frame's. */
  size: number;
  /** Seconds. */
  fadeIn: number;
  fadeOut: number;
  anim: OverlayAnim;
}
export interface TextOverlay extends OverlayBase {
  kind: "text";
  text: string;
  /** "#rrggbb"; `outline` null: none. */
  color: string;
  outline: string | null;
  font: OverlayFont;
}
export interface ImageOverlay extends OverlayBase {
  kind: "image";
  path: string;
}
export interface ClipOverlay extends OverlayBase {
  kind: "video";
  path: string;
  /** Where in the clip it begins, seconds. */
  from: number;
  fill: OverlayFill;
}
/** Something shown over a track's picture; the later in the list, the higher. */
export type Overlay = TextOverlay | ImageOverlay | ClipOverlay;

/** The event "deck-overlays" has the same with `deck`. */
export interface DeckOverlays {
  trackId: number;
  overlays: Overlay[];
}

/** What the video editor opens with. */
export interface OverlayInfo {
  overlays: Overlay[];
  /** Files of theirs that are not there. */
  missing: string[];
  /** The track's film, if it has one, for the editor's picture. */
  media: DeckMedia;
  /** What to tell the DJ: their file could not be read as a whole. */
  note?: string | null;
}

/** A file chosen for an overlay. */
export interface OverlayMedia {
  kind: "image" | "video";
}

export interface EngineSnapshot {
  decks: DeckSnapshot[];
  masterPeak: [number, number];
  headphonePeak: [number, number];
  limiterGain: number;
  cpuLoad: number;
  sampleRate: number;
  xruns: number;
  running: boolean;
  error: string | null;
  sampler: SamplerSnapshot;
  masterFxOn: boolean[];
  /** The sandbox, while on: the deck the audience hears, where and how. */
  sandbox: SandboxSnapshot | null;
  /** An announcement being heard: in the hall, or in the headphones only. */
  announce: { playing: boolean; phones: boolean; progress: number };
}

export interface SandboxSettings {
  /** The hall in the left ear, the rehearsal in the right one. */
  split: boolean;
}

export interface SandboxSnapshot {
  deck: number;
  /** Seconds into the track. */
  position: number;
  tempo: number;
  gain: number;
}

/** What a deck's filter knob does. */
export type ColorFx = "filter" | "echo" | "space" | "noise" | "crush" | "jet" | "roll" | "pitch";

export interface SamplerSnapshot {
  loaded: boolean[];
  playing: boolean[];
  /** Playing and not muted (an unmute pad between presses runs silently). */
  audible: boolean[];
  progress: number[];
  peak: [number, number];
}

export type SampleMode = "drop" | "loop";
export type Trigger = "stutter" | "onOff" | "hold" | "unmute";

export interface PadView {
  name: string;
  mode: SampleMode;
  trigger: Trigger;
  volume: number;
  bpm: number | null;
  /** The part that plays, as fractions of the sample. */
  start: number;
  end: number;
  /** How it follows the deck heard. */
  follow: import("./sampleEdit").Follow;
  /** Level of the sample itself, dB. */
  gainDb: number;
  /** The file is gone. */
  missing: boolean;
  color: string | null;
  /** Stems heard, a bit each (vocal, melody, bass, kick, hihat); 0: all. */
  stems: number;
  /** Its key ("Am"). */
  key: string | null;
  keyMatch: import("./sampleEdit").KeyMatch;
  /** Semitones the sound playing now is moved by. */
  shift: number;
}

/** What the sample editor changes; what is left out stays. */
export interface PadChange {
  mode?: SampleMode;
  trigger?: Trigger;
  volume?: number;
  start?: number;
  end?: number;
  follow?: import("./sampleEdit").Follow;
  gainDb?: number;
  /** 0: none. */
  bpm?: number;
  name?: string;
  /** "": the sampler's own. */
  color?: string;
  stems?: number;
  /** "": not known. */
  key?: string;
  keyMatch?: import("./sampleEdit").KeyMatch;
}

export interface BankView {
  name: string;
  builtIn: boolean;
  pads: (PadView | null)[];
  /** Name of the track the bank belongs to. */
  track: string | null;
}

export interface SamplerView {
  banks: BankView[];
  active: number;
  /** The deck the sampler plays through; null: the master. */
  route: number | null;
  /** A pad being recorded from the master or the microphone. */
  recording: { bank: number; pad: number } | null;
}

export type RecordSource = { type: "deck"; value: number } | { type: "master" } | { type: "mic" };

export type SamplerAction =
  | { type: "padDown" | "padUp" | "stop"; value: number }
  | { type: "stopAll" }
  | { type: "volume"; value: number }
  | { type: "pfl"; value: boolean };

export interface TrackMeta {
  path: string;
  title: string;
  artist: string;
  album: string;
  genre: string;
  year: number | null;
  duration: number;
  bpm: number | null;
  key: string | null;
  comment: string;
  bitrate: number | null;
}

export type AutomixMode = "smart" | "fade" | "cut";

export interface AutomixSettings {
  mode: AutomixMode;
  /** Length of a fade, seconds. */
  fadeSecs: number;
  /** Length of a smart mix, beats. */
  beats: number;
  /** Start mixes on a phrase line and bring the next track in so its drop lands as the mix ends. */
  phrases: boolean;
  /** Mix length from the tracks' outro and intro (8–64 beats) instead of `beats`. */
  fit: boolean;
}

export interface AutomixState {
  on: boolean;
  settings: AutomixSettings;
  /** Deck being played from. */
  deck: number | null;
  mixing: boolean;
  /** Position in the current track where the next mix starts. */
  mixAt: number | null;
  /** The next mix: its length (seconds of the current track), where the
   *  next track starts (seconds) and its length in bars. */
  mixLen: number | null;
  mixIn: number | null;
  mixBars: number | null;
}

/** Why a mix starts or enters where it does (worded by mixTiming.ts). */
export type MixWhy = "hand" | "outro" | "phrase" | "bar" | "late" | "drop" | "intro" | "firstBar" | "cue";

/** When to mix from one track into another, and how they fit. */
export interface MixAdvice {
  from: string;
  to: string | null;
  /** Seconds in A where the blend starts, and its length in seconds of A. */
  outAt: number;
  len: number;
  mode: AutomixMode;
  /** The blend in bars, when it is beat based. */
  bars: number | null;
  /** Seconds in B to start it from. */
  inAt: number | null;
  /** Seconds after the blend starts when B's main part (drop) arrives. */
  dropIn: number | null;
  whyOut: MixWhy;
  whyIn: MixWhy | null;
  outroBars: number | null;
  introBars: number | null;
  /** B's tempo change to match what is heard on A, percent. */
  shift: number | null;
  /** B matches at half or double tempo. */
  half: boolean;
  key: KeyMatch | null;
  /** Both keys known and they do not go together. */
  clash: boolean;
  /** Semitones of Key Match on B that make the keys go together. */
  keyFix: number | null;
  /** B's tempo change moves its pitch audibly: Key Lock helps. */
  keyLock: boolean;
}

/** What is heard on a deck now: tempo with the fader, key after pitch / Key Match. */
export interface Heard {
  bpm: number | null;
  camelot: string | null;
}

/** A song waiting in the karaoke queue, and who sings it. */
export interface KaraokeEntry {
  id: number;
  singer: string;
  path: string;
  /** Semitones up or down for the singer. */
  key: number;
  /** The song's title and artist (from the library, else the file name). */
  title: string;
  artist: string;
}

export interface KaraokeSung {
  singer: string;
  path: string;
  /** Unix seconds. */
  at: number;
}

export interface KaraokeSettings {
  /** Automix plays between singers. */
  background: boolean;
}

/** Where an update from GitHub stands. */
export type UpdatePhase = "idle" | "off" | "checking" | "latest" | "downloading" | "ready" | "installing" | "error";

export interface UpdateStatus {
  phase: UpdatePhase;
  /** This app's version. */
  current: string;
  /** The newer one found. */
  version: string | null;
  /** What is new in it. */
  notes: string | null;
  /** Bytes downloaded, of how many. */
  done: number;
  total: number | null;
  message: string | null;
  /** Why it did not install when asked (music playing…). */
  wait: string | null;
  settings: UpdateSettings;
}

export interface UpdateSettings {
  /** Look for an update at start. */
  check: boolean;
  /** Install it at start by itself while the decks are empty. */
  auto: boolean;
}

/** How a listed word matches a sung one: whole word, its start, anywhere in it. */
export type CensorMatching = "word" | "start" | "part";
/** What censoring does to the sound: nothing, the voice goes (with stems), all of it goes. */
export type CensorSound = "off" | "voice" | "mute";

/** Karaoke censoring: words in stars on the screens, quiet in the sound. */
export interface CensorSettings {
  on: boolean;
  words: string[];
  matching: CensorMatching;
  /** Stars instead of the words on the screens. */
  screen: boolean;
  sound: CensorSound;
}

/** A track's lyrics for the editor, and where they come from. */
export interface LyricsInfo {
  text: string;
  origin: "file" | "zip" | "tag" | "none";
  /** The .lrc file saving writes. */
  file: string;
}

export interface KaraokeState {
  settings: KaraokeSettings;
  queue: KaraokeEntry[];
  /** Who is singing (or about to: `starting`). */
  now: { deck: number | null; entry: KaraokeEntry; starting: boolean } | null;
  /** Who sang lately, the latest first. */
  sung: KaraokeSung[];
}

export interface TransitionSide {
  path: string;
  duration: number;
  grid: [number, number] | null;
  /** A floating grid's anchors: [beat, seconds]. */
  anchors: [number, number][];
  waveformRate: number | null;
  /** Set by hand: mix out of the outgoing track, mix in of the incoming one. */
  point: number | null;
  /** Where Automix would put it. */
  auto: number;
  structure: TrackStructure | null;
}

export interface TransitionInfo {
  from: TransitionSide;
  to: TransitionSide;
  mode: AutomixMode;
  /** Seconds of the outgoing track. */
  len: number;
  /** The planned mix, each track heard at its own tempo and key. */
  advice: MixAdvice | null;
}

/** Tags to write: a field left out stays as it is, "" clears it. */
export interface TagEdit {
  title?: string;
  artist?: string;
  album?: string;
  genre?: string;
  comment?: string;
  year?: string;
  bpm?: string;
  key?: string;
}

export interface TagResult {
  written: number;
  /** "file name: reason" for each file left as it was. */
  failed: string[];
}

/** A hot cue's name and colour ("#rrggbb"; none: the pad's own colour). */
export interface CueLabel {
  name?: string;
  color?: string | null;
}

/** Every point the DJ can place on a track (seconds). */
export interface Poi {
  cue: number | null;
  hotCues: (number | null)[];
  /** Names and colours of the hot cues, by pad. */
  hotLabels: CueLabel[];
  savedLoops: ([number, number] | null)[];
  mixIn: number | null;
  mixOut: number | null;
}

export interface PoiInfo {
  poi: Poi;
  duration: number;
  /** BPM and first beat. */
  grid: [number, number] | null;
  waveformRate: number | null;
}

export interface LibraryTrack {
  path: string;
  title: string;
  artist: string;
  album: string;
  genre: string;
  year: number | null;
  duration: number;
  bpm: number | null;
  key: string | null;
  camelot: string | null;
  folder: string;
  added: number;
  /** Analysis (grid, key) has run on this file. */
  analyzed: boolean;
  /** 0-5 stars. */
  rating: number;
  color: string | null;
  comment: string;
  plays: number;
  lastPlayed: number | null;
}

/** A playlist (or the Sidelist) in the sidebar. */
export interface ListView {
  id: number;
  name: string;
  kind: "sidelist" | "automix" | "playlist" | "filter";
  count: number;
  /** A filter's rule (JSON, see filters.ts). */
  rule: string | null;
}

/** A day with plays, "2026-12-16" in local time. */
export interface HistoryDay {
  day: string;
  count: number;
}

export interface Play {
  path: string;
  /** Unix seconds when it came in. */
  played: number;
}

/** Batch analysis progress. */
export interface AnalyzeProgress {
  done: number;
  total: number;
  failed: number;
  running: boolean;
}

export interface Library {
  folders: string[];
  tracks: LibraryTrack[];
}

export type Routing = "master" | "masterHeadphones" | "splitMono" | "externalMixer";
export type CrossfaderCurve = "smooth" | "full" | "cut";
export type XfAssign = "thru" | "left" | "right";

export interface AudioConfig {
  device: string | null;
  sampleRate: number | null;
  bufferSize: number | null;
  routing: Routing;
}

export interface DeviceInfo {
  name: string;
  maxChannels: number;
  sampleRates: number[];
  isDefault: boolean;
}

export interface StreamInfo {
  device: string;
  sampleRate: number;
  channels: number;
  bufferSize: number | null;
  format: string;
}

export interface AudioStatus {
  config: AudioConfig;
  stream: StreamInfo | null;
}

export interface DeckLoadedEvent {
  deck: number;
  trackId: number;
  meta: TrackMeta;
  duration: number;
  hotLabels: CueLabel[];
}

/** The names and colours of a deck's hot cues changed. */
export interface DeckLabelsEvent {
  deck: number;
  trackId: number;
  labels: CueLabel[];
}

export interface DeckAnalyzedEvent {
  deck: number;
  trackId: number;
  bpm: number | null;
  firstBeat: number | null;
  /** A floating grid's anchors: [beat, seconds]. */
  anchors: [number, number][];
  gridEdited: boolean;
  key: string | null;
  camelot: string | null;
  waveformRate: number;
  loudnessDb: number;
  structure: TrackStructure | null;
}

/** Grid put on a deck by hand or reset to the detected one. */
export interface DeckGridEvent {
  deck: number;
  trackId: number;
  bpm: number | null;
  firstBeat: number | null;
  anchors: [number, number][];
  gridEdited: boolean;
  structure: TrackStructure | null;
}

/** A part of a track, as the structure analysis hears it. */
export type Part = "intro" | "main" | "break" | "drop" | "outro";

/** A track's bars, phrases and parts. All positions are seconds. */
export interface TrackStructure {
  /** Beats the detected grid was renumbered by so beat 0 opens a bar. */
  shift: number;
  /** How sure the downbeat and the phrase lines are, 0 … 1. */
  barSure: number;
  phraseSure: number;
  firstBar: number;
  lastBar: number;
  /** Phrase starts. */
  phrases: number[];
  /** Back to back from firstBar to lastBar. */
  parts: { from: number; to: number; part: Part }[];
  /** Where the main part starts and the outro starts. */
  mainAt: number | null;
  outroAt: number | null;
  introBars: number | null;
  outroBars: number | null;
  /** Where the sound ends. */
  soundEnd: number;
}

export type DeckAction =
  | { type: "play" | "pause" | "togglePlay" | "stop" | "cueDown" | "cueUp" }
  | { type: "loopIn" | "loopOut" | "loopExit" | "reloop" | "loopHalve" | "loopDouble" | "loopRollEnd" }
  | { type: "seek" | "setTempo" | "setBend" | "autoLoop" | "loopRoll" | "beatJump" | "scratchMove" | "setKeyShift"; value: number }
  | { type: "setVolume" | "setGainDb" | "setFilter"; value: number }
  | { type: "setSync" | "setQuantize" | "setKeyLock" | "setSlip" | "setMetronome" | "scratchTouch" | "setPfl" | "setNoReverse" | "setBeatHold"; value: boolean }
  | { type: "hotCue" | "hotCueRelease" | "hotCueDelete"; value: number }
  | { type: "savedLoop" | "savedLoopJump" | "savedLoopDelete"; value: number }
  | { type: "slice"; value: { index: number; beats: number } }
  | { type: "cueLoop"; value: { index: number; beats: number; hold: boolean } }
  | { type: "setFx"; value: { slot: number; kind: FxKind | null } }
  | { type: "setFxOn"; value: { slot: number; on: boolean } }
  | { type: "setFxParam"; value: { slot: number; index: number; value: number } }
  | { type: "setColorFx"; value: ColorFx }
  | { type: "setFilterResonance"; value: number }
  | { type: "setEq"; value: { band: number; value: number } }
  | { type: "setXfAssign"; value: XfAssign }
  | { type: "setStemGains"; value: number[] };

export type MixerAction =
  | { type: "crossfader" | "masterVolume" | "headphoneVolume" | "headphoneMix"; value: number }
  | { type: "crossfaderCurve"; value: CrossfaderCurve }
  | { type: "masterFx"; value: { slot: number; kind: FxKind | null } }
  | { type: "masterFxOn"; value: { slot: number; on: boolean } }
  | { type: "masterFxParam"; value: { slot: number; index: number; value: number } }
  | { type: "mixFx"; value: ColorFx | null };

export type RecordFormat = "wav" | "flac" | "ogg" | "aac" | "mp3";
export type RecordQuality = "low" | "mid" | "high";

export interface RecordSettings {
  /** null: the Music/DJ Mode folder. */
  folder: string | null;
  format: RecordFormat;
  bits: 16 | 24;
  quality: RecordQuality;
  waitForSound: boolean;
  tracklist: boolean;
  source: "master" | "headphones";
  /** A new file for every track. */
  split: boolean;
  /** Start recording when music starts. */
  autoStart: boolean;
  /** Mix the microphone into the recording. */
  microphone: boolean;
}

export interface RecordStatus {
  recording: boolean;
  waiting: boolean;
  secs: number;
  bytes: number;
  file: string;
  folder: string;
  /** Frames lost because the disk could not keep up. */
  dropped: number;
  tracks: number;
}

export type CastFormat = "ogg" | "aac" | "mp3";
export type CastTarget = "direct" | "icecast" | "shoutcast";

export interface CastSettings {
  target: CastTarget;
  format: CastFormat;
  kbps: number;
  /** Direct: the port listeners connect to. */
  port: number;
  host: string;
  serverPort: number;
  mount: string;
  user: string;
  password: string;
  /** Shoutcast 2: the stream number. */
  streamId: number;
  name: string;
  genre: string;
  description: string;
  url: string;
  public: boolean;
  titles: boolean;
  microphone: boolean;
}

export interface CastStatus {
  live: boolean;
  state: "connecting" | "live" | "retrying" | "off";
  error: string | null;
  secs: number;
  bytes: number;
  listeners: number;
  title: string;
  /** Direct: where listeners connect. */
  links: string[];
  target: CastTarget;
}

export interface RecordStopped {
  file: string;
  folder: string;
  secs: number;
  bytes: number;
  /** Files it is in. */
  parts: number;
  tracks: number;
  error: string | null;
}

export type ImportSource = "itunes" | "rekordbox" | "traktor" | "serato";

export interface ImportFound {
  source: ImportSource;
  path: string;
}

export interface ImportPreview {
  tracks: number;
  lists: number;
  found: number;
  missing: number;
}

export interface ImportReport {
  lists: number;
  added: number;
  missing: number;
  tagged: number;
  points: number;
}

/** A key and what it does (`code` is the physical key, any layout). */
export interface KeyBinding {
  code: string;
  shift: boolean;
  /** The deck the script is for; null: the mix as a whole. */
  deck: number | null;
  script: string;
  label: string;
}

/** A pad of the "own" pad page. */
export interface UserPad {
  label: string;
  script: string;
}

export interface Controls {
  keys: KeyBinding[];
  pads: UserPad[];
  lights: (boolean | null)[][];
}

export interface ScriptError {
  at: number;
  message: string;
}

export interface ControlDoc {
  name: string;
  group: string;
  help: string;
}

export interface ControlDocs {
  verbs: ControlDoc[];
  queries: ControlDoc[];
}

/** A value a script changed that the window shows. */
export interface ControlShown {
  deck: number | null;
  key: "volume" | "gainDb" | "eq" | "filter" | "crossfader" | "masterVolume" | "phonesVolume" | "phonesMix" | "loopBeats" | "jumpBeats" | "vinyl";
  band: number | null;
  value: number;
}

/** What a script asks the window to do. */
export type ControlUi =
  | { kind: "pad"; deck: number; index: number; down: boolean; shift: boolean }
  | { kind: "padPage"; deck: number; page: string }
  | { kind: "sampler"; deck: number; index: number; down: boolean }
  | { kind: "browse"; by: number }
  | { kind: "load"; deck: number }
  | { kind: "loadFree" }
  | { kind: "loadPath"; deck: number; path: string }
  | { kind: "sandbox"; on: boolean }
  | { kind: "broadcast"; on: boolean }
  | { kind: "videoRecord"; on: boolean }
  | { kind: "layout"; name: Layout | "next" }
  | { kind: "scratchView"; on: boolean | null }
  | { kind: "fxParam"; deck: number; index: number; value: number | null; by: number | null };

/** A phone or tablet connected as a remote. */
export interface RemotePhone {
  id: number;
  ip: string;
  device: string;
}

export interface RemoteView {
  enabled: boolean;
  port: number;
  /** What the QR code holds (with the key). */
  link: string | null;
  /** No network: only this computer can connect. */
  offline: boolean;
  listening: boolean;
  error: string | null;
  phones: RemotePhone[];
}

/** `cc14`: a fader sent as two controllers, `number` and `number` + 32. */
export type MidiKind = "note" | "cc" | "pitch" | "cc14";
export type MidiMode = "button" | "fader" | "twos" | "offset" | "sign";

/** How a control is lit, where 127 and 0 back to it are not enough. */
export interface MidiLight {
  channel: number | null;
  on: number;
  off: number;
  /** "#rrggbb" of the lit and the unlit pad, on a device that has colours. */
  color: string | null;
  idle: string | null;
}

/** A control of a MIDI device and the script it runs. */
export interface MidiMap {
  /** The device's port name; "" — any device. */
  device: string;
  kind: MidiKind;
  /** 0…15 (shown as 1…16). */
  channel: number;
  number: number;
  mode: MidiMode;
  deck: number | null;
  script: string;
  label: string;
  /** A fader waits until it reaches the value. */
  takeover: boolean;
  /** Light the control by the script's state. */
  led: boolean;
  /** Counts only with `led`. */
  light?: MidiLight;
}

/** A mapping that comes with the app, or was imported from a file. */
export interface ReadyMapping {
  id: string;
  name: string;
  maker: string;
  /** The maker's document it was written from. */
  source: { title: string; url: string } | null;
  /** Somebody tried it on the device itself. */
  tested: boolean;
  note: string;
  imported: boolean;
  kind: "midi" | "hid";
  /** The connected device it fits: a port name or a HID id. */
  device: string | null;
  on: boolean;
  /** Steps of the jog per turn, for a controller that has one. */
  turn: number | null;
  measured: boolean;
  rows: MidiMap[];
  hidRows: HidMap[];
}

/** `counter`: counts on and wraps; `delta`: signed steps in each report. */
export type HidMode = "button" | "fader" | "counter" | "delta";

/** Where in a device's reports a control is. */
export interface HidFound {
  report: number;
  /** First bit, from the first data byte. */
  at: number;
  /** Bits, 1…16. */
  len: number;
  mode: HidMode;
  min: number;
  max: number;
}

/** A control of a HID device and the script it runs. */
export interface HidMap extends HidFound {
  device: string;
  invert: boolean;
  deck: number | null;
  script: string;
  label: string;
  takeover: boolean;
}

export interface HidSettings {
  enabled: boolean;
  /** Ids of the devices to open. */
  picked: string[];
  maps: HidMap[];
}

export interface HidDevice {
  id: string;
  name: string;
  maker: string;
  connected: boolean;
  picked: boolean;
  /** Why it did not open. */
  error: string | null;
}

export interface HidView {
  settings: HidSettings;
  /** HID works on this system. */
  supported: boolean;
  devices: HidDevice[];
  /** How many are not listed: keyboards, mice, security keys. */
  hidden: number;
}

export interface HidLearn {
  device: string;
  phase: "quiet" | "move" | "done" | "failed";
  found?: HidFound | null;
  error?: string | null;
}

export interface HidIncoming {
  device: string;
  report: number;
  hex: string;
}

export interface MidiDevice {
  name: string;
  /** Lights can be sent back. */
  output: boolean;
}

/** One message, as Key Learn and the monitor see it. */
export interface MidiIncoming {
  device: string;
  kind: MidiKind;
  channel: number;
  number: number;
  value: number;
  down: boolean;
}

export type ClockLeader = "auto" | "a" | "b" | "c" | "d";

export interface ClockSettings {
  enabled: boolean;
  /** MIDI outputs the clock goes to. */
  outputs: string[];
  /** Mac: the "DJ Mode Clock" port other apps listen to. */
  virtualPort: boolean;
  leader: ClockLeader;
  /** Start and Stop together with the leading deck. */
  follow: boolean;
  delayMs: number;
}

export interface OscSettings {
  enabled: boolean;
  port: number;
  localOnly: boolean;
  /** Empty: back to whoever sent the last message. */
  feedbackHost: string;
  feedbackPort: number;
}

export interface SyncSettings {
  clock: ClockSettings;
  osc: OscSettings;
}

export interface SyncView {
  settings: SyncSettings;
  outputs: string[];
  clock: { enabled: boolean; bpm: number; deck: number | null; running: boolean; starting: boolean; error: string | null };
  osc: { listening: string | null; error: string | null; sender: string | null };
  ip: string | null;
  virtualPort: boolean;
}

/** `relative`: the needle's place means nothing; `smart`: a needle put
 * elsewhere takes the track there; `absolute`: the track is under the needle. */
export type TimecodeMode = "relative" | "smart" | "absolute";

/** A plain tone, the app's own signal, or a record whose code was learned. */
export type TimecodeRecord = "tone" | "own" | "learned";

/** The law the places of a learned record are written by. */
export interface RecordCode {
  bits: number;
  taps: number;
  origin: number;
  feature: number;
  invert: boolean;
}

export interface TimecodeDeck {
  /** First input channel of the deck's pair (0: inputs 1–2), or off. */
  input: number | null;
  /** The record's tone at 33⅓ rpm, Hz. */
  tone: number;
  rpm45: boolean;
  reverse: boolean;
  mode: TimecodeMode;
  record: TimecodeRecord;
  /** Kept while another record is on. */
  learned: RecordCode | null;
}

export interface TimecodeConfig {
  device: string | null;
  decks: TimecodeDeck[];
}

export interface TimecodeInfo {
  device: string;
  sampleRate: number;
  channels: number;
}

export interface TimecodeStatus {
  config: TimecodeConfig;
  info: TimecodeInfo | null;
  error: string | null;
}

/** How the next track's key sits against the one playing (Camelot wheel). */
export type KeyMatch = "same" | "adjacent" | "relative" | "boost" | "drop" | "diagonal" | "semitone";

/** Which way the DJ wants the energy to go. */
export type Mood = "keep" | "up" | "down";

/** A library track that would go well next, and why. */
export interface Pick {
  track: LibraryTrack;
  /** 0–100. */
  score: number;
  /** The tempo change that matches it to the deck, percent. */
  shift: number | null;
  key: KeyMatch | null;
  /** 1–10. */
  energy: number | null;
  why: string[];
  warn: string[];
  /** Linked by the DJ to the track it is picked for. */
  link: LinkKind | null;
}

/** `direct`: goes well after the track asked about; `backward`: before it. */
export type LinkKind = "direct" | "backward";

/** What the DJ linked to a track, and what played near it in past sets
 * (nothing linked already). Library tracks only. */
export interface TrackLinks {
  direct: LibraryTrack[];
  backward: LibraryTrack[];
  near: { track: LibraryTrack; times: number }[];
}

export interface Picks {
  /** The playing track's energy, 1–10. */
  energy: number | null;
  picks: Pick[];
}

/** A track of the open catalogue (Deezer). */
export interface WebTrack {
  id: number;
  artist: string;
  title: string;
  album: string;
  cover: string;
  duration: number;
  bpm: number | null;
  shift: number | null;
  link: string;
  /** A YouTube search for it. */
  youtube: string;
  /** The library's copy, when there is one. */
  have: string | null;
  key: string | null;
  camelot: string | null;
  /** Tempo and key were heard from the catalogue's 30-second preview. */
  heard: boolean;
  /** How its key sits against the deck's. */
  keyMatch: KeyMatch | null;
  /** Semitones of Key Match that make clashing keys mix. */
  keyFix: number | null;
  /** How well it would go next, 0–100. */
  fit: number;
}

export interface OnlineTracks {
  /** The artist as the catalogue knows them. */
  artist: string;
  tracks: WebTrack[];
}

export interface DownloadTools {
  ytdlp: string | null;
  ffmpeg: string | null;
  /** Where downloads go. */
  folder: string;
}

export interface DownloadEvent {
  id: string;
  state: "running" | "done" | "error" | "cancelled";
  /** 0–100. */
  progress: number;
  path: string | null;
  message: string | null;
  /** "Artist — Title", once known. */
  label: string | null;
  /** The deck it is going to (running) or went on (done). */
  deck: number | null;
  phase: "meta" | "download" | "convert" | "place" | null;
}

/** What a scheduled event does. */
export type ScheduleAct =
  | { kind: "track"; path: string }
  | { kind: "text"; text: string }
  | { kind: "script"; script: string; end: string }
  /** As a phrase of the window «Анонс»: `file` set, it is played and `text` is its name. */
  | { kind: "announce"; text: string; file: string | null }
  | { kind: "slides" };

/** When it starts: seconds after the schedule starts, or a time of day (minutes after midnight). */
export type ScheduleWhen = { kind: "after"; secs: number } | { kind: "at"; minute: number };

export type ScheduleStop = { kind: "never" } | { kind: "for"; secs: number } | { kind: "until"; minute: number };

export interface ScheduleRepeat {
  /** Seconds from one start to the next; 0: once. */
  every: number;
  /** How many times in all; 0: as long as the schedule runs. */
  times: number;
}

export interface ScheduleEvent {
  id: number;
  name: string;
  act: ScheduleAct;
  when: ScheduleWhen;
  stop: ScheduleStop;
  repeat: ScheduleRepeat;
  on: boolean;
}

export interface Schedule {
  name: string;
  events: ScheduleEvent[];
}

export interface ScheduleUpcoming {
  id: number;
  /** Unix seconds. */
  at: number;
  until: number | null;
}

export interface ScheduleView {
  schedule: Schedule;
  /** Names of the kept schedules. */
  saved: string[];
  /** Unix seconds it started, while it runs. */
  since: number | null;
  /** Events going on. */
  active: number[];
  /** Starts in the next hours, soonest first. */
  upcoming: ScheduleUpcoming[];
}

/** The track cleaner for one track. */
export interface CleanInfo {
  edits: import("./clean").Edit[];
  /** Why this track cannot be edited, if it cannot. */
  whyNot: string | null;
  /** Where new tracks go. */
  folder: string;
}

export interface CleanExported {
  path: string;
  title: string;
  /** Seconds. */
  length: number;
}

// ---------------------------------------------------------- announcements --

/** Words for the system's voice, or a sound file (then `text` is its name). */
export interface Phrase {
  text: string;
  file: string | null;
}

export interface AnnounceSettings {
  /** A voice's id; null: by the language of the text. */
  voice: string | null;
  /** 1: as the voice speaks by itself. */
  speed: number;
  /** Semitones. */
  pitch: number;
  echo: boolean;
  /** The music meanwhile: quieter, without its singer, or as it is. */
  over: "duck" | "voice" | "none";
  /** How much quieter, dB. */
  duckDb: number;
  volume: number;
  /** `announce N` plays the one numbered N, from 1. */
  phrases: Phrase[];
}

export interface AnnounceView {
  settings: AnnounceSettings;
  /** Why nothing can be heard in the headphones alone, if so. */
  phones: string | null;
  /** A voice is being made. */
  busy: boolean;
  mac: boolean;
}

export interface Voice {
  id: string;
  name: string;
  /** "ru-RU" */
  lang: string;
}

// -------------------------------------------------------- guests' requests --

/** Where the guests may search for a song. */
export type RequestCatalog = { kind: "off" } | { kind: "all" } | { kind: "list"; id: number };

export interface RequestSettings {
  enabled: boolean;
  port: number;
  /** The evening's name, as the guests see it. */
  title: string;
  catalog: RequestCatalog;
}

export interface RequestItem {
  id: number;
  /** Unix seconds. */
  at: number;
  name: string;
  song: string;
  message: string;
  /** The library's file, when the guest picked the song there. */
  path: string | null;
  state: "new" | "queued";
  unread: boolean;
  reply: string;
}

export interface RequestsView {
  settings: RequestSettings;
  /** What the QR code holds. */
  link: string | null;
  /** No network: only this computer can open the page. */
  offline: boolean;
  listening: boolean;
  error: string | null;
  /** Newest first. */
  items: RequestItem[];
  unread: number;
}

// --------------------------------------------------------------- podcast --

export interface PodcastShow {
  title: string;
  author: string;
  description: string;
  /** `ru`, `en-US`. */
  language: string;
  /** Where the folder will be on the web. */
  address: string;
  explicit: boolean;
  /** There is a cover (the app looks for itself). */
  cover: boolean;
}

export interface PodcastTrack {
  secs: number;
  artist: string;
  title: string;
}

/** What the user writes about an episode. */
export interface PodcastEpisodeText {
  number: number;
  title: string;
  description: string;
  /** Tracks in the description and as chapters. */
  tracklist: boolean;
}

export interface PodcastEpisode extends PodcastEpisodeText {
  guid: string;
  /** RFC 3339. */
  date: string;
  secs: number;
  /** Of the file now; 0: it is not in the folder any more. */
  bytes: number;
  file: string;
  tracks: PodcastTrack[];
}

export interface NewPodcastEpisode extends PodcastEpisodeText {
  /** The recording. */
  path: string;
}

export interface PodcastDraft {
  path: string;
  number: number;
  title: string;
  secs: number;
  tracks: PodcastTrack[];
  /** Made into MP3 (otherwise copied as it is). */
  convert: boolean;
}

export interface PodcastView {
  show: PodcastShow;
  folder: string;
  /** Newest first. */
  episodes: PodcastEpisode[];
  /** The feed's address, once there is a feed. */
  feed: string | null;
  /** What the feed still needs: "title", "cover", "address". */
  missing: string[];
  /** Why the folder cannot be used, if it cannot. */
  problem: string | null;
}
