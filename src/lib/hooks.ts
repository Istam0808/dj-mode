import { useEffect, useRef, type RefObject } from "react";
import { escapeIsFor } from "./escape";

/** Run `cb` on every animation frame while mounted. */
export function useAnimationFrame(cb: (now: number) => void) {
  const ref = useRef(cb);
  ref.current = cb;
  useEffect(() => {
    let id = 0;
    const loop = (t: number) => {
      ref.current(t);
      id = requestAnimationFrame(loop);
    };
    id = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(id);
  }, []);
}

/**
 * A canvas redrawn every frame at device resolution. `draw` gets a context
 * already scaled to CSS pixels.
 */
export function useCanvas(
  draw: (ctx: CanvasRenderingContext2D, w: number, h: number, now: number) => void,
) {
  const ref = useRef<HTMLCanvasElement>(null);
  const size = useRef({ w: 0, h: 0, dpr: 1 });

  const paint = (now: number) => {
    const c = ref.current;
    const { w, h, dpr } = size.current;
    if (!c || w === 0 || h === 0) return;
    const ctx = c.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    draw(ctx, w, h, now);
  };
  const latest = useRef(paint);
  latest.current = paint;

  useEffect(() => {
    const c = ref.current;
    if (!c) return;
    const ro = new ResizeObserver(() => {
      const dpr = window.devicePixelRatio || 1;
      const w = c.clientWidth;
      const h = c.clientHeight;
      size.current = { w, h, dpr };
      c.width = Math.max(1, Math.round(w * dpr));
      c.height = Math.max(1, Math.round(h * dpr));
      // A new size empties the canvas: without this it blinks when a panel
      // around it comes or goes.
      latest.current(performance.now());
    });
    ro.observe(c);
    return () => ro.disconnect();
  }, []);

  useAnimationFrame(paint);

  return ref;
}

/**
 * Escape for a dialog or a panel over the window, while `on`; `box` is an
 * element in it. Whose the key is gets settled before anyone acts on it: by the
 * time it comes up here, the dialog it was for may be gone.
 */
export function useEscape(on: boolean, box: RefObject<Element | null>, act: () => void) {
  const latest = useRef(act);
  latest.current = act;
  useEffect(() => {
    if (!on) return;
    let ours = false;
    const settle = (e: KeyboardEvent) => (ours = e.key === "Escape" && escapeIsFor(box.current, e.target, document.querySelectorAll(".modal-backdrop")));
    const key = () => ours && latest.current();
    window.addEventListener("keydown", settle, true);
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("keydown", settle, true);
      window.removeEventListener("keydown", key);
    };
  }, [on, box]);
}

/**
 * Relative pointer drag: calls `onDelta(dx, dy, event)` with movement since
 * the last event, while the pointer is captured.
 */
export function dragHandlers(
  onDelta: (dx: number, dy: number, e: PointerEvent) => void,
  onStart?: (e: React.PointerEvent) => void,
  onEnd?: () => void,
) {
  return {
    onPointerDown(e: React.PointerEvent) {
      if (e.button !== 0) return;
      const el = e.currentTarget as HTMLElement;
      el.setPointerCapture(e.pointerId);
      let lx = e.clientX;
      let ly = e.clientY;
      onStart?.(e);
      const move = (ev: PointerEvent) => {
        onDelta(ev.clientX - lx, ev.clientY - ly, ev);
        lx = ev.clientX;
        ly = ev.clientY;
      };
      const up = () => {
        el.removeEventListener("pointermove", move);
        el.removeEventListener("pointerup", up);
        el.removeEventListener("pointercancel", up);
        onEnd?.();
      };
      el.addEventListener("pointermove", move);
      el.addEventListener("pointerup", up);
      el.addEventListener("pointercancel", up);
    },
  };
}
