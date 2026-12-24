// Links between tracks on the decks: the icon and menu in a deck's header,
// the place in it to drop library tracks on, and the switch in the picks.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import { fileTitle, linkKind } from "../lib/linkText";
import { DECK_NAMES, shownDecks, useStore } from "../lib/store";
import { deckTrack, linkTracks, unlinkTracks, useDeckTrack, useTrackLinks } from "../lib/trackLinks";
import type { LibraryTrack, TrackLinks } from "../lib/types";
import { ContextMenu, type MenuItem } from "./ContextMenu";

/** Linked tracks listed in the menu; the rest are in the picks panel. */
const MENU_MAX = 10;

/** Two links of a chain. */
export function LinkIcon() {
  return (
    <svg className="tl-icon" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" aria-hidden="true">
      <path d="M6.5 4.8H4.7a3.2 3.2 0 0 0 0 6.4h1.8M9.5 4.8h1.8a3.2 3.2 0 0 1 0 6.4H9.5M5.6 8h4.8" />
    </svg>
  );
}

/** Link `to` after `from`, or take the link away. */
export function LinkToggle({ from, to, linked }: { from: string; to: string; linked: boolean }) {
  const title = linked ? "Убрать связь" : "Связать";
  return (
    <button
      className={`tl-toggle ${linked ? "on" : ""}`}
      title={title}
      aria-label={title}
      aria-pressed={linked}
      onClick={() => (linked ? unlinkTracks(from, to) : linkTracks(from, [to]))}
      onDoubleClick={(e) => e.stopPropagation()}
    >
      <LinkIcon />
    </button>
  );
}

function LinkMenu({ deck, own, links, at, onClose }: { deck: number; own: string | null; links: TrackLinks | null; at: { x: number; y: number }; onClose: () => void }) {
  const decks = useStore((s) => s.decks);
  const four = useStore((s) => s.fourDecks);
  const items = useMemo(() => {
    const others = shownDecks(four).filter((d) => d !== deck);
    const row = (arrow: string) => (t: LibraryTrack): MenuItem => ({
      label: `${arrow} ${t.title || fileTitle(t.path)}`,
      sub: [
        ...others.map((d) => ({ label: `На деку ${DECK_NAMES[d]}`, onClick: () => useStore.getState().loadTrack(d, t.path) })),
        { label: "Убрать связь", danger: true, separator: true, onClick: () => own && unlinkTracks(own, t.path) },
      ],
    });
    const linked = own && links ? [...links.direct.map(row("→")), ...links.backward.map(row("←"))] : [];
    const shown = linked.slice(0, MENU_MAX);
    if (linked.length > MENU_MAX) shown.push({ label: `Ещё ${linked.length - MENU_MAX} — в «Подборе переходов»`, disabled: true });
    if (shown.length) shown[0] = { ...shown[0], separator: true };
    return [
      ...others.map((d): MenuItem => {
        const m = deckTrack(d) ? decks[d].meta : null;
        const on = !!m && linkKind(links, m.path) != null;
        return {
          label: `${on ? "Убрать связь" : "Связать"} с треком на деке ${DECK_NAMES[d]}`,
          hint: m ? m.title || fileTitle(m.path) : undefined,
          disabled: !own || !m || m.path === own,
          onClick: () => own && m && (on ? unlinkTracks(own, m.path) : linkTracks(own, [m.path])),
        };
      }),
      ...shown,
      { label: "Открыть «Подбор переходов»", separator: true, onClick: () => useStore.getState().openSource({ kind: "suggest", deck }) },
    ];
  }, [deck, own, decks, four, links]);
  return <ContextMenu className="tl-menu" x={at.x} y={at.y} items={items} onClose={onClose} />;
}

/** The links of a deck's track: the button for its header (lit when there
 * are any), the menu while it is open, and what opens it. */
export function useDeckLinks(deck: number): { button: React.ReactNode; menu: React.ReactNode; open: (x: number, y: number) => void } {
  const path = useDeckTrack(deck);
  const epoch = useTrackLinks((s) => s.epoch);
  const [got, setGot] = useState<{ path: string; links: TrackLinks } | null>(null);
  const [at, setAt] = useState<{ x: number; y: number } | null>(null);
  const shut = useRef(0);

  useEffect(() => {
    if (!path) return;
    let alive = true;
    api.trackLinks(path).then(
      (links) => alive && setGot(links && { path, links }),
      () => undefined,
    );
    return () => {
      alive = false;
    };
  }, [path, epoch]);

  const open = useCallback((x: number, y: number) => setAt({ x, y }), []);
  const close = useCallback(() => {
    shut.current = performance.now();
    setAt(null);
  }, []);

  const links = got && got.path === path ? got.links : null;
  const n = links ? links.direct.length + links.backward.length : 0;
  const title = n ? `Связи трека: ${n}` : "Связать этот трек с другим";
  return {
    button: path && (
      <button
        className={`tl-btn ${n ? "on" : ""}`}
        title={title}
        aria-label={title}
        aria-haspopup="menu"
        aria-expanded={at != null}
        onClick={(e) => {
          // The press that shut the menu was on this button: leave it shut.
          if (performance.now() - shut.current < 400) return;
          const r = e.currentTarget.getBoundingClientRect();
          open(r.left, r.bottom + 3);
        }}
      >
        <LinkIcon />
      </button>
    ),
    menu: at && <LinkMenu deck={deck} own={path} links={links} at={at} onClose={close} />,
    open,
  };
}

/** Whether library tracks are being dragged over this element. By the
 * pointer's place: WebKit does not move :hover while a button is held. */
export function useDragOver(ref: React.RefObject<HTMLElement | null>): boolean {
  return useStore((s) => {
    const r = s.drag && ref.current?.getBoundingClientRect();
    return !!r && !!s.drag && s.drag.x >= r.left && s.drag.x < r.right && s.drag.y >= r.top && s.drag.y < r.bottom;
  });
}

/** While library tracks are dragged: the part of a loaded deck's header
 * that links them to its track instead of loading. */
export function LinkDrop({ deck }: { deck: number }) {
  const ref = useRef<HTMLDivElement>(null);
  const dragging = useStore((s) => s.drag != null);
  const shown = useDeckTrack(deck) != null && dragging;
  const over = useDragOver(ref);
  if (!shown) return null;
  return (
    <div ref={ref} className={`tl-drop ${over ? "over" : ""}`} data-link={deck}>
      <LinkIcon /> Связать
    </div>
  );
}
