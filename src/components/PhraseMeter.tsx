// Where a deck is in its 8-bar phrase: cells on the common wave, a count
// under the deck's times. A click puts the deck into the same phrase as
// the other playing deck (worked out in Rust: phrases.rs).
import { useRef } from "react";
import { api } from "../lib/api";
import { beatAt } from "../lib/grid";
import { useAnimationFrame } from "../lib/hooks";
import { phraseAt } from "../lib/mixTiming";
import { alignText, phraseBar, phraseBeat, phraseOrigin, samePhrase, waveGrid, type PhrasePlace } from "../lib/rhythm";
import { DECK_COLORS, DECK_NAMES, live, trackPosition, useStore } from "../lib/store";

/** Jump into the other playing deck's phrase, and say what came of it. */
export function alignPhrase(deck: number) {
  const { notify } = useStore.getState();
  api.phraseAlign(deck).then(
    ({ beats, to }) => notify(alignText(DECK_NAMES[deck], beats, DECK_NAMES[to] ?? "")),
    (e) => notify(String(e)),
  );
}

/** Where the deck's track is in its phrase; null without a track or a grid.
 * Without phrases found it counts from the first bar. */
export function phrasePlace(deck: number, now: number): PhrasePlace | null {
  const info = useStore.getState().decks[deck];
  const snap = live.status?.decks[deck];
  if (!snap?.loaded || snap.trackId !== info.trackId || !snap.bpm) return null;
  const grid = waveGrid(info, snap);
  if (!grid) return null;
  const beat = beatAt(grid, trackPosition(deck, now));
  return { at: phraseBeat(beat, phraseOrigin(grid, info.structure?.phrases ?? null)), bpm: snap.bpm * (1 + snap.tempo) };
}

const hint = (deck: number) => `Фраза из 8 тактов. Щелчок — поставить деку ${DECK_NAMES[deck]} в ту же фразу, что у другой играющей деки`;

/** Eight cells, a bar each, filled up to now, and «5/8». Outlined while the
 * phrase runs together with that of `lead`. */
export function PhraseMeter({ deck, lead }: { deck: number; lead: number | null }) {
  const box = useRef<HTMLButtonElement>(null);
  const text = useRef<HTMLSpanElement>(null);
  const last = useRef(-1);
  const found = useStore((s) => !!s.decks[deck].structure?.phrases.length);
  useAnimationFrame((now) => {
    const el = box.current;
    if (!el || !text.current) return;
    const own = phrasePlace(deck, now);
    const bar = own ? phraseBar(own) : 0;
    if (bar !== last.current) {
      last.current = bar;
      el.style.setProperty("--bar", String(bar));
      text.current.textContent = bar ? `${bar}/8` : "—";
    }
    const other = own && lead != null && lead !== deck ? phrasePlace(lead, now) : null;
    const state = !own ? "none" : lead === deck ? "lead" : other && samePhrase(own, other) ? "same" : "off";
    if (el.dataset.state !== state) el.dataset.state = state;
  });
  return (
    <button
      ref={box}
      className={`rw-phrase ${found ? "" : "guess"}`}
      style={{ "--deck": DECK_COLORS[deck] } as React.CSSProperties}
      title={found ? hint(deck) : "Фразы не найдены: считаю от первого такта"}
      onClick={() => alignPhrase(deck)}
    >
      <b>{DECK_NAMES[deck]}</b>
      <i className="rw-cells" />
      <span ref={text} className="rw-bar">
        —
      </span>
    </button>
  );
}

/** «фраза 5/24» under the deck's times, empty while there are no phrases.
 * Written past React, and only when the phrase changes. */
export function PhraseText({ deck }: { deck: number }) {
  const ref = useRef<HTMLButtonElement>(null);
  const last = useRef("");
  useAnimationFrame((now) => {
    if (!ref.current) return;
    const info = useStore.getState().decks[deck];
    const snap = live.status?.decks[deck];
    const p = info.structure && snap?.loaded && snap.trackId === info.trackId ? phraseAt(info.structure.phrases, trackPosition(deck, now)) : null;
    const text = p ? `фраза ${p.n}/${p.of}` : "";
    if (text !== last.current) {
      ref.current.textContent = text;
      last.current = text;
    }
  });
  return <button ref={ref} className="mx-phrase" title={hint(deck)} onClick={() => alignPhrase(deck)} />;
}
