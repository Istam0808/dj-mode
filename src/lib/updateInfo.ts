// Words for an update's progress (no Tauri here: tested in Node).

/** Downloaded share, 0…100, or null while the size is unknown. */
export function percent(done: number, total: number | null): number | null {
  if (!total || total <= 0) return null;
  return Math.min(100, Math.max(0, Math.round((done / total) * 100)));
}

/** What keeps the app from restarting now: the sound must not stop. */
export function waitReason(s: { playing: boolean; recording: boolean; video: boolean; live: boolean }): string | null {
  if (s.playing) return "Играет музыка — обновите, когда закончите";
  if (s.recording) return "Идёт запись микса";
  if (s.video) return "Идёт запись видео";
  if (s.live) return "Идёт трансляция";
  return null;
}

/** The first few lines of what is new, without commit trailers. */
export function shortNotes(notes: string | null, lines = 6): string[] {
  if (!notes) return [];
  const out = notes
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l && !/^(co-authored-by|signed-off-by):/i.test(l));
  return out.length > lines ? [...out.slice(0, lines), "…"] : out;
}
