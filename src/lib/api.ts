// Typed wrappers around the Tauri commands.
import { invoke } from "@tauri-apps/api/core";
import type { Edit } from "./clean";
import type { FxPreset } from "./fx";
import type { LookSettings, Theme } from "./look";
import type {
  AnnounceSettings,
  AnnounceView,
  AudioConfig,
  AudioStatus,
  AutomixSettings,
  AutomixState,
  CastFormat,
  CastSettings,
  ControlDocs,
  Controls,
  DeckAction,
  DeviceInfo,
  HidSettings,
  HidView,
  HistoryDay,
  Heard,
  ImportFound,
  ImportPreview,
  ImportReport,
  ImportSource,
  KaraokeSettings,
  CensorSettings,
  UpdateSettings,
  UpdateStatus,
  Schedule,
  ScheduleView,
  CleanInfo,
  CleanExported,
  NewPodcastEpisode,
  PodcastDraft,
  PodcastEpisodeText,
  PodcastShow,
  PodcastView,
  PadChange,
  Phrase,
  KaraokeState,
  LyricsInfo,
  DownloadTools,
  Mood,
  OnlineTracks,
  Overlay,
  OverlayInfo,
  OverlayMedia,
  Picks,
  KeyBinding,
  Library,
  ListView,
  MidiDevice,
  MidiMap,
  MixAdvice,
  MixerAction,
  NeuralId,
  NeuralSettings,
  NeuralStatus,
  Play,
  Poi,
  PoiInfo,
  ReadyMapping,
  RecordFormat,
  RecordSettings,
  RemoteView,
  RecordSource,
  RequestSettings,
  RequestsView,
  ScratchBank,
  ScratchBanks,
  ScratchPattern,
  ScratchView,
  SamplerAction,
  SamplerView,
  SandboxSettings,
  ScriptError,
  StemsInfo,
  StemsMode,
  StreamInfo,
  SyncSettings,
  SyncView,
  TagEdit,
  TagResult,
  TimecodeConfig,
  TimecodeDeck,
  TimecodeInfo,
  TimecodeMode,
  TimecodeStatus,
  TrackLinks,
  TransitionInfo,
  UserPad,
  VideoOutSettings,
  VideoOutStatus,
  VideoSettings,
  VideoView,
  Voice,
} from "./types";

function report(e: unknown) {
  console.warn(e);
}

export const api = {
  deck(deck: number, action: DeckAction) {
    invoke("deck_action", { deck, action }).catch(report);
  },
  mixer(action: MixerAction) {
    invoke("mixer_action", { action }).catch(report);
  },
  load(deck: number, path: string) {
    return invoke<void>("load_track", { deck, path });
  },
  eject(deck: number) {
    return invoke<void>("eject", { deck });
  },
  /** `anchors` ([beat, seconds], two or more) make a floating grid. */
  setGrid(deck: number, trackId: number, bpm: number, firstBeat: number, anchors?: [number, number][]) {
    return invoke<void>("set_grid", { deck, trackId, bpm, firstBeat, anchors: anchors && anchors.length >= 2 ? anchors : null });
  },
  resetGrid(deck: number, trackId: number) {
    return invoke<void>("reset_grid", { deck, trackId });
  },
  async waveform(deck: number, trackId: number): Promise<Uint8Array> {
    const buf = await invoke<ArrayBuffer>("deck_waveform", { deck, trackId });
    return new Uint8Array(buf);
  },
  /** Envelopes of a deck's stems: vocal, melody, bass, kick, hihat, a byte
   * each, per waveform bin. Fails until the parts are ready. */
  async stemWave(deck: number, trackId: number): Promise<Uint8Array> {
    return new Uint8Array(await invoke<ArrayBuffer>("deck_stem_wave", { deck, trackId }));
  },
  /** Jump `deck` into the same 8-bar phrase as the loudest other playing
   * deck. Beats moved (0: together already) and that deck; a refusal fails
   * with its text. */
  phraseAlign(deck: number) {
    return invoke<{ beats: number; to: number }>("phrase_align", { deck });
  },
  audioDevices() {
    return invoke<DeviceInfo[]>("audio_devices");
  },
  audioStatus() {
    return invoke<AudioStatus>("audio_status");
  },
  audioApply(config: AudioConfig) {
    return invoke<StreamInfo>("audio_apply", { config });
  },
  library() {
    return invoke<Library>("library_get");
  },
  addFolder(path: string) {
    return invoke<void>("library_add_folder", { path });
  },
  removeFolder(path: string) {
    return invoke<Library>("library_remove_folder", { path });
  },
  rescan() {
    return invoke<void>("library_rescan");
  },
  /** Analyse these tracks, or all not analysed yet. Returns how many. */
  analyze(paths?: string[]) {
    return invoke<number>("library_analyze", { paths: paths ?? null });
  },
  analyzeStop() {
    return invoke<void>("library_analyze_stop");
  },
  tagsWrite(paths: string[], edit: TagEdit, fromName: boolean, rating?: number, color?: string) {
    return invoke<TagResult>("tags_write", { paths, edit, fromName, rating: rating ?? null, color: color ?? null });
  },
  poiGet(path: string) {
    return invoke<PoiInfo>("poi_get", { path });
  },
  poiSet(path: string, poi: Poi) {
    return invoke<void>("poi_set", { path, poi });
  },
  async trackWaveform(path: string): Promise<Uint8Array> {
    return new Uint8Array(await invoke<ArrayBuffer>("track_waveform", { path }));
  },
  automixGet() {
    return invoke<AutomixState>("automix_get");
  },
  automixStart() {
    return invoke<void>("automix_start");
  },
  automixStop() {
    return invoke<void>("automix_stop");
  },
  automixSkip() {
    return invoke<void>("automix_skip");
  },
  automixSettings(settings: AutomixSettings) {
    return invoke<void>("automix_settings", { settings });
  },
  /** Put files in the Automix queue: at the end, or `next` to play. */
  controlKey(code: string, shift: boolean, down: boolean) {
    return invoke<boolean>("control_key", { code, shift, down });
  },
  controlKeysUp() {
    return invoke<void>("control_keys_up");
  },
  controlPad(index: number, deck: number, down: boolean) {
    return invoke<void>("control_pad", { index, deck, down });
  },
  controlUiState(deck: number, ui: { pitchRange: number; vinyl: boolean; loopBeats: number; jumpBeats: number }) {
    return invoke<void>("control_ui_state", { deck, ui });
  },
  controlCheck(script: string) {
    return invoke<ScriptError | null>("control_check", { script });
  },
  controlDocs() {
    return invoke<ControlDocs>("control_docs");
  },
  controlsGet() {
    return invoke<Controls>("controls_get");
  },
  keymapSet(keys: KeyBinding[]) {
    return invoke<void>("keymap_set", { keys });
  },
  keymapReset() {
    return invoke<KeyBinding[]>("keymap_reset");
  },
  userPadsSet(pads: UserPad[]) {
    return invoke<void>("user_pads_set", { pads });
  },
  midiDevices() {
    return invoke<MidiDevice[]>("midi_devices");
  },
  midiMapsGet() {
    return invoke<MidiMap[]>("midi_maps_get");
  },
  midiMapsSet(maps: MidiMap[]) {
    return invoke<void>("midi_maps_set", { maps });
  },
  midiLearn(on: boolean) {
    return invoke<void>("midi_learn", { on });
  },
  midiWatch(on: boolean) {
    return invoke<void>("midi_watch", { on });
  },
  /** Mappings that come with the app and imported ones. */
  controllersReady() {
    return invoke<ReadyMapping[]>("controllers_ready");
  },
  controllerReadySet(id: string, on: boolean) {
    return invoke<void>("controller_ready_set", { id, on });
  },
  /** Steps of its jog per turn as measured; 0 forgets them. */
  controllerTurn(id: string, steps: number) {
    return invoke<void>("controller_turn", { id, steps });
  },
  /** Copy its rows to the user's own and switch it off. Gives all own rows. */
  controllerAdopt(id: string) {
    return invoke<MidiMap[]>("controller_adopt", { id });
  },
  controllerImport(path: string) {
    return invoke<ReadyMapping>("controller_import", { path });
  },
  controllerRemove(id: string) {
    return invoke<void>("controller_remove", { id });
  },
  /** `device`: a MIDI port's name or a HID id. */
  controllerExport(path: string, device: string, name: string) {
    return invoke<void>("controller_export", { path, device, name });
  },
  hidGet() {
    return invoke<HidView>("hid_get");
  },
  hidSet(settings: HidSettings) {
    return invoke<void>("hid_set", { settings });
  },
  /** Find a control by moving it (`hid-learn` tells how it goes); null stops. */
  hidLearn(device: string | null) {
    return invoke<void>("hid_learn", { device });
  },
  /** Reports of the open devices as `hid-in`. */
  hidWatch(on: boolean) {
    return invoke<void>("hid_watch", { on });
  },
  timecodeDevices() {
    return invoke<DeviceInfo[]>("timecode_devices");
  },
  timecodeStatus() {
    return invoke<TimecodeStatus>("timecode_status");
  },
  timecodeApply(config: TimecodeConfig) {
    return invoke<TimecodeInfo | null>("timecode_apply", { config });
  },
  timecodeCalibrate(deck: number) {
    return invoke<TimecodeDeck>("timecode_calibrate", { deck });
  },
  /** Without reopening the input. */
  timecodeMode(deck: number, mode: TimecodeMode) {
    return invoke<void>("timecode_mode", { deck, mode });
  },
  /** Work out the code of the record on `deck`; `timecode-learn` tells how it goes. */
  timecodeLearn(deck: number) {
    return invoke<TimecodeDeck>("timecode_learn", { deck });
  },
  timecodeSignalSave(path: string) {
    return invoke<void>("timecode_signal_save", { path });
  },
  syncGet() {
    return invoke<SyncView>("sync_get");
  },
  syncSet(settings: SyncSettings) {
    return invoke<void>("sync_set", { settings });
  },
  oscLayoutSave(kind: "phone" | "tablet", path: string) {
    return invoke<void>("osc_layout_save", { kind, path });
  },
  clockStart(start: boolean) {
    return invoke<void>("clock_start", { start });
  },
  sandboxSet(on: boolean) {
    return invoke<void>("sandbox_set", { on });
  },
  sandboxSettings() {
    return invoke<SandboxSettings | null>("sandbox_settings");
  },
  setSandboxSettings(settings: SandboxSettings) {
    return invoke<void>("set_sandbox_settings", { settings });
  },
  importSources() {
    return invoke<ImportFound[]>("import_sources");
  },
  importPreview(source: ImportSource, path: string) {
    return invoke<ImportPreview>("import_preview", { source, path });
  },
  importLibrary(source: ImportSource, path: string, whole: boolean) {
    return invoke<ImportReport>("import_library", { source, path, whole });
  },
  automixAdd(paths: string[], next: boolean) {
    return invoke<number>("automix_add", { paths, next });
  },
  karaokeGet() {
    return invoke<KaraokeState>("karaoke_get");
  },
  /** Songs into the karaoke queue for `singer`: at the end, or `next` on top. */
  karaokeAdd(paths: string[], singer: string, next: boolean) {
    return invoke<number[]>("karaoke_add", { paths, singer, next });
  },
  karaokeEdit(id: number, singer: string, key: number) {
    return invoke<void>("karaoke_edit", { id, singer, key });
  },
  karaokeMove(id: number, before: number | null) {
    return invoke<void>("karaoke_move", { id, before });
  },
  karaokeRemove(id: number) {
    return invoke<void>("karaoke_remove", { id });
  },
  karaokeClear() {
    return invoke<void>("karaoke_clear");
  },
  /** The next singer: entry `id`, or the top of the queue. */
  karaokeSing(id: number | null) {
    return invoke<void>("karaoke_sing", { id });
  },
  karaokeSkip() {
    return invoke<void>("karaoke_skip");
  },
  karaokeSettings(settings: KaraokeSettings) {
    return invoke<void>("karaoke_settings", { settings });
  },
  updateGet() {
    return invoke<UpdateStatus>("update_get");
  },
  /** Look on GitHub for a newer version now (the answer comes as `update-status`). */
  updateCheck() {
    return invoke<void>("update_check");
  },
  /** Install the downloaded update; the app starts again. */
  updateInstall() {
    return invoke<void>("update_install");
  },
  updateSettings(settings: UpdateSettings) {
    return invoke<void>("update_settings", { settings });
  },
  cleanGet(path: string) {
    return invoke<CleanInfo>("clean_get", { path });
  },
  cleanSave(path: string, edits: Edit[]) {
    return invoke<Edit[]>("clean_save", { path, edits });
  },
  cleanExport(path: string, edits: Edit[], label: string) {
    return invoke<CleanExported>("clean_export", { path, edits, label });
  },
  overlaysGet(path: string) {
    return invoke<OverlayInfo>("overlays_get", { path });
  },
  overlaysSave(path: string, overlays: Overlay[]) {
    return invoke<void>("overlays_save", { path, overlays });
  },
  /** What a file is to an overlay; it may be shown then. Rejects one that will not do. */
  overlayMedia(path: string) {
    return invoke<OverlayMedia>("overlay_media", { path });
  },
  scheduleGet() {
    return invoke<ScheduleView>("schedule_get");
  },
  scheduleSet(schedule: Schedule) {
    return invoke<ScheduleView>("schedule_set", { schedule });
  },
  scheduleRun(on: boolean) {
    return invoke<void>("schedule_run", { on });
  },
  scheduleFire(id: number, on: boolean) {
    return invoke<void>("schedule_fire", { id, on });
  },
  scheduleSave(name: string) {
    return invoke<ScheduleView>("schedule_save", { name });
  },
  scheduleOpen(name: string) {
    return invoke<ScheduleView>("schedule_open", { name });
  },
  scheduleDelete(name: string) {
    return invoke<ScheduleView>("schedule_delete", { name });
  },
  scheduleClear() {
    return invoke<ScheduleView>("schedule_clear");
  },
  announceGet() {
    return invoke<AnnounceView>("announce_get");
  },
  /** The system's voices, asked for anew each time. */
  announceVoices() {
    return invoke<Voice[]>("announce_voices");
  },
  /** Comes back as kept. */
  announceSet(settings: AnnounceSettings) {
    return invoke<AnnounceSettings>("announce_set", { settings });
  },
  /** Into the hall, or the headphones alone. Seconds of sound; 0: another
   * one, or a stop, came while the voice was being made. */
  announcePlay(phrase: Phrase, phones: boolean) {
    return invoke<number>("announce_play", { phrase, phones });
  },
  announceStop() {
    return invoke<void>("announce_stop");
  },
  /** Onto a free pad of the sampler's bank for them: "АНОНСЫ · пэд 3". */
  announceToPad(phrase: Phrase) {
    return invoke<string>("announce_to_pad", { phrase });
  },
  requestsGet() {
    return invoke<RequestsView>("requests_get");
  },
  requestsSet(settings: RequestSettings) {
    return invoke<RequestsView>("requests_set", { settings });
  },
  /** All of them have been read. */
  requestsSeen() {
    return invoke<void>("requests_seen");
  },
  requestsReply(id: number, text: string) {
    return invoke<void>("requests_reply", { id, text });
  },
  requestsRemove(id: number) {
    return invoke<void>("requests_remove", { id });
  },
  /** Nothing more from this guest until the app is started again. */
  requestsBlock(id: number) {
    return invoke<void>("requests_block", { id });
  },
  requestsClear() {
    return invoke<void>("requests_clear");
  },
  /** `path` into the Automix queue for request `id`. 0: it is there already. */
  requestsAutomix(id: number, path: string) {
    return invoke<number>("requests_automix", { id, path });
  },
  /** The guest's message on the video screen, for 20 seconds. */
  requestsScreen(id: number) {
    return invoke<void>("requests_screen", { id });
  },
  censorGet() {
    return invoke<CensorSettings>("censor_get");
  },
  /** Saves the settings; returns them as kept (the word list cleaned). */
  censorSet(settings: CensorSettings) {
    return invoke<CensorSettings>("censor_set", { settings });
  },
  transitionGet(from: string, to: string) {
    return invoke<TransitionInfo>("transition_get", { from, to });
  },
  transitionSet(from: string, mixOut: number | null, to: string, mixIn: number | null) {
    return invoke<void>("transition_set", { from, mixOut, to, mixIn });
  },
  reveal(path: string) {
    return invoke<void>("reveal_file", { path });
  },

  lists() {
    return invoke<ListView[]>("lists_get");
  },
  listCreate(name: string) {
    return invoke<number>("list_create", { name });
  },
  /** `rule`: a filters.ts Rule as JSON. */
  filterCreate(name: string, rule: string) {
    return invoke<number>("filter_create", { name, rule });
  },
  filterUpdate(id: number, name: string, rule: string) {
    return invoke<void>("filter_update", { id, name, rule });
  },
  listRename(id: number, name: string) {
    return invoke<void>("list_rename", { id, name });
  },
  listDelete(id: number) {
    return invoke<void>("list_delete", { id });
  },
  listPaths(id: number) {
    return invoke<string[]>("list_paths", { id });
  },
  /** Returns how many were added (files already in the list are skipped). */
  listAdd(id: number, paths: string[]) {
    return invoke<number>("list_add", { id, paths });
  },
  listRemove(id: number, paths: string[]) {
    return invoke<void>("list_remove", { id, paths });
  },
  /** Move files to just before `before`, or to the end. */
  listMove(id: number, paths: string[], before: string | null) {
    return invoke<void>("list_move", { id, paths, before });
  },
  listClear(id: number) {
    return invoke<void>("list_clear", { id });
  },
  listShuffle(id: number) {
    return invoke<void>("list_shuffle", { id });
  },
  listRemovePlayed(id: number) {
    return invoke<number>("list_remove_played", { id });
  },
  listSaveAs(id: number, name: string) {
    return invoke<number>("list_save_as", { id, name });
  },
  listExport(id: number, file: string) {
    return invoke<void>("list_export", { id, file });
  },
  historyDays() {
    return invoke<HistoryDay[]>("history_days");
  },
  historyDay(day: string) {
    return invoke<Play[]>("history_day", { day });
  },

  /** `stamp`: local date and time for the file name. Returns the file name. */
  fxPresets() {
    return invoke<FxPreset[]>("fx_presets");
  },
  setFxPresets(presets: FxPreset[]) {
    return invoke<FxPreset[]>("set_fx_presets", { presets });
  },

  recordStart(stamp: string) {
    return invoke<string>("record_start", { stamp });
  },
  recordStop() {
    return invoke<void>("record_stop");
  },
  recordSettings() {
    return invoke<{ settings: RecordSettings; defaultFolder: string; formats: RecordFormat[] }>("record_settings");
  },
  setRecordSettings(settings: RecordSettings) {
    return invoke<void>("set_record_settings", { settings });
  },
  podcastGet() {
    return invoke<PodcastView>("podcast_get");
  },
  /** About the podcast, or another folder for it ("": the usual one). */
  podcastSet(change: { show?: PodcastShow; folder?: string }) {
    return invoke<PodcastView>("podcast_set", { show: change.show ?? null, folder: change.folder ?? null });
  },
  podcastCover(jpeg: Uint8Array) {
    return invoke<PodcastView>("podcast_cover", jpeg);
  },
  podcastCoverImage() {
    return invoke<ArrayBuffer>("podcast_cover_image");
  },
  podcastDraft(path: string) {
    return invoke<PodcastDraft>("podcast_draft", { path });
  },
  /** On the way `podcast-progress`. */
  podcastAdd(episode: NewPodcastEpisode) {
    return invoke<PodcastView>("podcast_add", { episode });
  },
  podcastCancel() {
    return invoke<void>("podcast_cancel");
  },
  podcastEdit(guid: string, episode: PodcastEpisodeText) {
    return invoke<PodcastView>("podcast_edit", { guid, episode });
  },
  podcastRemove(guid: string) {
    return invoke<PodcastView>("podcast_remove", { guid });
  },
  broadcastStart() {
    return invoke<void>("broadcast_start");
  },
  broadcastStop() {
    return invoke<void>("broadcast_stop");
  },
  broadcastSettings() {
    return invoke<{ settings: CastSettings; formats: CastFormat[]; lan: string | null }>("broadcast_settings");
  },
  setBroadcastSettings(settings: CastSettings) {
    return invoke<void>("set_broadcast_settings", { settings });
  },
  remoteGet() {
    return invoke<RemoteView>("remote_get");
  },
  remoteSet(enabled: boolean, port: number) {
    return invoke<RemoteView>("remote_set", { enabled, port });
  },
  remoteNewKey() {
    return invoke<RemoteView>("remote_new_key");
  },
  remoteDecks(decks: number) {
    invoke("remote_decks", { decks }).catch(report);
  },
  videoGet() {
    return invoke<VideoView>("video_get");
  },
  videoSet(settings: VideoSettings) {
    return invoke<void>("video_set", { settings }).catch(report);
  },
  /** Slides over films too, or not; no `on`: the other way round. */
  videoSlides(on?: boolean) {
    return invoke<void>("video_slides", { on: on ?? null });
  },
  videoWindow(open?: boolean, screen: "video" | "singer" = "video") {
    return invoke<void>("video_window", { open: open ?? null, screen });
  },
  /** The output window full screen (`on`), or the other way round. */
  videoFullscreen(on?: boolean, screen: "video" | "singer" = "video") {
    invoke("video_fullscreen", { on: on ?? null, screen }).catch(report);
  },
  videoMix(x: number) {
    invoke("video_mix", { x }).catch(report);
  },
  videoTransition() {
    invoke("video_transition").catch(report);
  },
  videoLog(message: string) {
    invoke("video_log", { message }).catch(() => {});
  },
  videoOutGet() {
    return invoke<{ settings: VideoOutSettings; status: VideoOutStatus } | null>("video_out_get");
  },
  /** Refused while it runs. */
  videoOutSet(settings: VideoOutSettings) {
    return invoke<void>("video_out_set", { settings });
  },
  /** `stamp`: local date and time for the file name. */
  videoOutStart(sink: "file", stamp: string) {
    return invoke<VideoOutStatus>("video_out_start", { sink, stamp });
  },
  videoOutStop(sink: "file") {
    return invoke<void>("video_out_stop", { sink });
  },
  /** The session's clock now, ms. */
  videoOutClock() {
    return invoke<number>("video_out_clock");
  },
  /** Compressed pictures (see video/avframes.ts). */
  videoOutPush(session: number, packets: Uint8Array) {
    return invoke<void>("video_out_push", packets, { headers: { "x-session": String(session) } });
  },
  /** The window cannot compress the picture: the session ends. */
  videoOutFail(message: string) {
    return invoke<void>("video_out_fail", { message });
  },
  /** The cover image of the track on a deck (its bytes). */
  deckCover(deck: number, trackId: number) {
    return invoke<ArrayBuffer>("deck_cover", { deck, trackId });
  },
  /** The CD+G graphics of the deck's track (next to it or in its ZIP). */
  deckCdg(deck: number, trackId: number) {
    return invoke<ArrayBuffer>("deck_cdg", { deck, trackId });
  },
  lyricsGet(path: string) {
    return invoke<LyricsInfo>("lyrics_get", { path });
  },
  /** Gives the name of the .lrc file written. */
  lyricsSave(path: string, text: string) {
    return invoke<string>("lyrics_save", { path, text });
  },
  /** Library tracks that go well after `reference` (the deck as heard). */
  suggestTracks(reference: { path: string; bpm: number | null; camelot: string | null }, exclude: string[], mood: Mood) {
    return invoke<Picks>("suggest_tracks", { reference, exclude, mood });
  },
  /** What is linked to a track, and what played near it before. */
  trackLinks(path: string) {
    return invoke<TrackLinks>("track_links", { path });
  },
  /** Every one of `to` goes well after `from`. Gives how many links are new. */
  trackLink(from: string, to: string[]) {
    return invoke<number>("track_link", { from, to });
  },
  /** Forget the link, whichever way it points. True if there was one. */
  trackUnlink(a: string, b: string) {
    return invoke<boolean>("track_unlink", { a, b });
  },
  /** When and how to mix from deck `from` into deck `to` (no deck: into a
   * track like A), with `heard` what A sounds like now; null until A is analysed. */
  mixPair(from: number, to: number | null, heard: Heard) {
    return invoke<MixAdvice | null>("mix_pair", { from, to, heard });
  },
  /** The same for up to 30 library files, in their order (null: no analysis yet). */
  mixPlans(from: number, paths: string[], heard: Heard) {
    return invoke<(MixAdvice | null)[]>("mix_plans", { from, to: paths.slice(0, 30), heard });
  },
  /** Similar tracks from the open catalogue. */
  /** Similar tracks from the open catalogue, ordered by how well tempo
   * and key (as the deck is heard) match; `previews`: tempo and key heard
   * from the catalogue's 30-second previews (progress: "online-progress"). */
  suggestOnline(artist: string, title: string, bpm: number | null, camelot: string | null = null, previews = true) {
    return invoke<OnlineTracks>("suggest_online", { artist, title, bpm, camelot, previews });
  },
  /** Open a YouTube or catalogue page in the browser. */
  openLink(url: string) {
    return invoke<void>("open_link", { url });
  },
  downloadTools() {
    return invoke<DownloadTools>("download_tools");
  },
  downloadFolder(path: string) {
    return invoke<DownloadTools>("download_folder", { path });
  },
  /** Progress comes as "download-progress". `deck` null and `anywhere`:
   * any empty deck; neither: the library only. */
  downloadTrack(id: string, artist: string, title: string, album: string | null = null, duration: number | null = null, deck: number | null = null, anywhere = false) {
    return invoke<void>("download_track", { id, artist, title, album, duration, deck, anywhere });
  },
  /** The track at a link (YouTube, SoundCloud…); returns the site's name. */
  downloadUrl(id: string, url: string, deck: number | null, anywhere = false) {
    return invoke<string>("download_url", { id, url, deck, anywhere });
  },
  downloadCancel(id: string) {
    return invoke<void>("download_cancel", { id });
  },
  stemsGet() {
    return invoke<StemsInfo>("stems_get");
  },
  stemsSetMode(mode: StemsMode) {
    return invoke<void>("stems_set_mode", { mode });
  },
  stemsSplit(deck: number) {
    invoke("stems_split", { deck }).catch(report);
  },
  /** Changes come as "neural-status", the whole of it each time. */
  neuralGet() {
    return invoke<NeuralStatus>("neural_get");
  },
  neuralSet(settings: NeuralSettings) {
    return invoke<void>("neural_set", { settings });
  },
  /** From the model's page; goes on where it was stopped. */
  neuralDownload(model: NeuralId) {
    return invoke<void>("neural_download", { model });
  },
  neuralCancel(model: NeuralId) {
    return invoke<void>("neural_cancel", { model });
  },
  /** The model's files, downloaded by hand: known by what is in them. */
  neuralAddFiles(paths: string[]) {
    return invoke<NeuralStatus>("neural_add_files", { paths });
  },
  neuralRemove(model: NeuralId) {
    return invoke<void>("neural_remove", { model });
  },
  /** Make the clean voice of these tracks ahead, one after another. */
  neuralPrepare(paths: string[]) {
    return invoke<void>("neural_prepare", { paths });
  },
  neuralPrepareStop() {
    return invoke<void>("neural_prepare_stop");
  },
  neuralClearCache() {
    return invoke<void>("neural_clear_cache");
  },

  sampler(action: SamplerAction) {
    invoke("sampler_action", { action }).catch(report);
  },
  lookGet() {
    return invoke<{ look: LookSettings; themes: Theme[] }>("look_get");
  },
  lookSet(look: LookSettings) {
    return invoke<void>("look_set", { look });
  },
  /** An empty id: kept as a new theme. Comes back with its id. */
  themeSave(theme: Theme) {
    return invoke<Theme>("theme_save", { theme });
  },
  themeDelete(id: string) {
    return invoke<void>("theme_delete", { id });
  },
  /** From a file, always as a new theme. */
  themeImport(path: string) {
    return invoke<Theme>("theme_import", { path });
  },
  themeExport(id: string, path: string) {
    return invoke<void>("theme_export", { id, path });
  },
  scratchGet() {
    return invoke<ScratchView>("scratch_get");
  },
  scratchSet(change: Partial<Pick<ScratchView, "pads" | "over" | "quantize">>) {
    return invoke<ScratchView>("scratch_set", { change });
  },
  /** An empty id: kept as a new pattern. `pad`: put on this pad too. */
  scratchSave(pattern: Omit<ScratchPattern, "builtIn">, pad: number | null) {
    return invoke<{ id: string; view: ScratchView }>("scratch_save", { pattern, pad });
  },
  scratchDelete(id: string) {
    return invoke<ScratchView>("scratch_delete", { id });
  },
  scratchPad(deck: number, pad: number, down: boolean) {
    return invoke<void>("scratch_pad", { deck, pad, down });
  },
  scratchStop(deck: number) {
    return invoke<void>("scratch_stop", { deck });
  },
  /** The editor's: play this pattern over and over; null: let go of it. */
  scratchTry(deck: number, pattern: Omit<ScratchPattern, "builtIn"> | null) {
    return invoke<void>("scratch_try", { deck, pattern });
  },
  scratchBanksGet() {
    return invoke<ScratchBanks>("scratch_banks_get");
  },
  /** All the banks at once; they come back cleaned. */
  scratchBanksSet(banks: { active: number; banks: ScratchBank[] }) {
    return invoke<ScratchBanks>("scratch_banks_set", { banks });
  },
  scratchBankLoad(deck: number, pad: number) {
    return invoke<void>("scratch_bank_load", { deck, pad });
  },
  scratchBankBack(deck: number) {
    return invoke<void>("scratch_bank_back", { deck });
  },
  /** The track of deck `from` on deck `to` as well: same place, same tempo. */
  cloneDeck(from: number, to: number) {
    return invoke<void>("clone_deck", { from, to });
  },
  samplerGet() {
    return invoke<SamplerView>("sampler_get");
  },
  samplerSelectBank(bank: number) {
    return invoke<SamplerView>("sampler_select_bank", { bank });
  },
  samplerAddBank() {
    return invoke<SamplerView>("sampler_add_bank");
  },
  samplerRenameBank(bank: number, name: string) {
    return invoke<SamplerView>("sampler_rename_bank", { bank, name });
  },
  samplerRemoveBank(bank: number) {
    return invoke<SamplerView>("sampler_remove_bank", { bank });
  },
  /** Decoded in the background: the result comes as `sampler-changed` or `sampler-error`. */
  samplerAssign(bank: number, pad: number, path: string) {
    return invoke<void>("sampler_assign", { bank, pad, path });
  },
  samplerRecord(bank: number, pad: number, source: RecordSource, beats: number) {
    return invoke<void>("sampler_record", { bank, pad, source, beats });
  },
  samplerRoute(deck: number | null) {
    return invoke<SamplerView>("sampler_route", { deck });
  },
  samplerLinkBank(bank: number, deck: number | null) {
    return invoke<SamplerView>("sampler_link_bank", { bank, deck });
  },
  samplerPeaks(bank: number, pad: number, points: number) {
    return invoke<number[]>("sampler_peaks", { bank, pad, points });
  },
  samplerClear(bank: number, pad: number) {
    return invoke<SamplerView>("sampler_clear", { bank, pad });
  },
  samplerPadSettings(bank: number, pad: number, change: PadChange) {
    return invoke<SamplerView>("sampler_pad_settings", { bank, pad, change });
  },
  samplerDetectKey(bank: number, pad: number) {
    return invoke<string>("sampler_detect_key", { bank, pad });
  },
};
