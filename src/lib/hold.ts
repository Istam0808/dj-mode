// Something held with the pointer: let go of when the pointer is, not when
// the button says so. The button may be gone by then: a controller turned the
// pads to another page, or the layout changed. No Tauri here: tested by node.

const ENDS = ["pointerup", "pointercancel"];

/** Run `done` once, when pointer `id` is let go of, wherever that is. */
export function untilLetGo(id: number, done: () => void, at: EventTarget = window) {
  const end = (e: Event) => {
    if ((e as PointerEvent).pointerId !== id) return;
    for (const t of ENDS) at.removeEventListener(t, end, true);
    done();
  };
  for (const t of ENDS) at.addEventListener(t, end, true);
}
