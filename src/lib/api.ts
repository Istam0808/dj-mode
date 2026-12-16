// Typed wrappers around the Tauri commands.
import { invoke } from "@tauri-apps/api/core";
import type {
  AudioConfig,
  AudioStatus,
  DeckAction,
  DeviceInfo,
  Library,
  MixerAction,
  StreamInfo,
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
  setGrid(deck: number, trackId: number, bpm: number, firstBeat: number) {
    return invoke<void>("set_grid", { deck, trackId, bpm, firstBeat });
  },
  resetGrid(deck: number, trackId: number) {
    return invoke<void>("reset_grid", { deck, trackId });
  },
  async waveform(deck: number, trackId: number): Promise<Uint8Array> {
    const buf = await invoke<ArrayBuffer>("deck_waveform", { deck, trackId });
    return new Uint8Array(buf);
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
};
